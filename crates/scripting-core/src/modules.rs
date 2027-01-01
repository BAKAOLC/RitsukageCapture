//! A module has a private lexical scope. Importing it twice shares that scope,
//! but the next script invocation starts with a fresh cache.
use super::*;
use std::fs;

#[derive(Debug, Clone)]
pub(super) struct Import {
    path: String,
    alias: Option<String>,
    bindings: Vec<(String, String)>,
}

impl Parser {
    fn aliases(&mut self) -> Result<Vec<(String, String)>, ScriptError> {
        let mut names = Vec::new();
        while !self.take("}") {
            let original = self.ident()?;
            let alias = if self.take("as") {
                self.ident()?
            } else {
                original.clone()
            };
            names.push((original, alias));
            if self.take("}") {
                break;
            }
            self.need(",")?;
        }
        Ok(names)
    }

    pub(super) fn import(&mut self) -> Result<Stmt, ScriptError> {
        let mut bindings = Vec::new();
        let mut alias = None;
        let path = if matches!(self.current().token, Token::String(_)) {
            let path = self.literal_string()?;
            if self.take("as") {
                alias = Some(self.ident()?);
            }
            path
        } else {
            let mut more = true;
            if !self.is("{") && !self.is("*") {
                bindings.push(("default".into(), self.ident()?));
                more = self.take(",");
            }
            if more {
                if self.take("*") {
                    self.need("as")?;
                    bindings.push(("*".into(), self.ident()?));
                } else {
                    self.need("{")?;
                    bindings.extend(self.aliases()?);
                }
            }
            let mut seen = HashSet::new();
            if bindings.iter().any(|(_, name)| !seen.insert(name)) {
                return Err(self.fail(tr!(duplicate_import_binding)));
            }
            self.need("from")?;
            self.literal_string()?
        };
        self.need(";")?;
        Ok(Stmt::Import(Import {
            path,
            alias,
            bindings,
        }))
    }

    pub(super) fn export(&mut self) -> Result<Stmt, ScriptError> {
        if self.statement_depth != 1 {
            return Err(self.fail(tr!(script_export_scope)));
        }
        if self.take("{") {
            let names = self.aliases()?;
            self.need(";")?;
            return Ok(Stmt::Export(names, None));
        }
        let default = self.take("default");
        let mut names = Vec::new();
        let statement = if (self.is("fn") || self.is("function"))
            && matches!(
                self.tokens.get(self.at + 1).map(|t| &t.token),
                Some(Token::Ident(_))
            ) {
            self.at += 1;
            let name = self.ident()?;
            let (params, body, result) = self.function_parts()?;
            self.take(";");
            names.push((
                name.clone(),
                if default {
                    "default".into()
                } else {
                    name.clone()
                },
            ));
            Stmt::Function(name, params, body, result)
        } else if default {
            let value = self.expression(1)?;
            if matches!(value, Expr::Function(..)) {
                self.take(";");
            } else {
                self.need(";")?;
            }
            // This name cannot be spelled by a script. A default expression
            // exports its evaluated value, not the variable it referenced.
            names.push(("\0default".into(), "default".into()));
            Stmt::Let(Binding::Name("\0default".into()), value, true, None)
        } else if self.is("let") || self.is("const") {
            let declaration = self.parse_stmt()?;
            if let Stmt::Let(binding, ..) = &declaration {
                binding.each_name(&mut |n| names.push((n.into(), n.into())));
            }
            declaration
        } else {
            return Err(self.fail(tr!(script_expected_export_declaration)));
        };
        Ok(Stmt::Export(names, Some(Box::new(statement))))
    }
}

pub(super) struct Module {
    scope: Env,
    exports: Option<HashMap<String, String>>,
    returned: Runtime,
}

impl Drop for Module {
    fn drop(&mut self) {
        // Release functions capturing their own defining scope.
        let mut frame = self.scope.0.borrow_mut();
        frame.vars.clear();
        frame.imports.clear();
    }
}
impl Module {
    pub(super) fn get(&self, name: &str) -> Option<Runtime> {
        match &self.exports {
            Some(exports) => self.scope.get(exports.get(name)?),
            None if name == "default" => Some(self.returned.clone()),
            None => match &self.returned {
                Runtime::Record(o) => o.get(name).cloned(),
                Runtime::Json(Value::Object(o)) => o.get(name).cloned().map(Runtime::Json),
                _ => None,
            },
        }
    }
    pub(super) fn snapshot(&self) -> Value {
        match &self.exports {
            Some(names) => Value::Object(
                names
                    .keys()
                    .filter_map(|n| self.get(n).map(|v| (n.clone(), json_value(&v))))
                    .collect(),
            ),
            None => json_value(&self.returned),
        }
    }
    fn value(self: &Rc<Self>) -> Runtime {
        if self.exports.is_some() {
            Runtime::Module(self.clone())
        } else {
            self.returned.clone()
        }
    }
}

pub(super) struct Modules {
    root: Rc<PathBuf>,
    loading: HashSet<PathBuf>,
    cache: HashMap<PathBuf, Rc<Module>>,
}
impl Modules {
    pub(super) fn new(path: &Path) -> Self {
        let root = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let key = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        Self {
            root: Rc::new(root),
            loading: HashSet::from([key]),
            cache: HashMap::new(),
        }
    }
}

fn located(err: ScriptError, file: &Path) -> ScriptError {
    let mut err = err.in_file(file);
    let message = match &mut err {
        ScriptError::Execution(msg) => msg,
        ScriptError::Diagnostic(diagnostic) => &mut diagnostic.message,
        _ => return err,
    };
    message.push_str(&format!(" ({})", file.display()));
    err
}

impl Stmt {
    fn bare(&self) -> &Stmt {
        match self {
            Self::Line(_, _, s) => s,
            _ => self,
        }
    }
    pub(super) fn function(&self) -> Option<&Stmt> {
        match self.bare() {
            declaration @ Self::Function(..) => Some(declaration),
            Self::Export(_, Some(s)) => s.function(),
            _ => None,
        }
    }
}

impl<E: RgScriptExecutor> Evaluator<'_, E> {
    pub(super) fn run(&mut self, program: &[Stmt]) -> Result<Runtime, ScriptError> {
        let module = self.run_module(program, self.modules.root.clone())?;
        Ok(module.value())
    }
    fn run_module(
        &mut self,
        program: &[Stmt],
        file: Rc<PathBuf>,
    ) -> Result<Rc<Module>, ScriptError> {
        let scope = Env::new(Some(self.env.clone()));
        scope.0.borrow_mut().file = Some(file);
        let mut module = Module {
            scope: scope.clone(),
            exports: None,
            returned: Runtime::Json(Value::Null),
        };
        for statement in program {
            if let Stmt::Export(names, _) = statement.bare() {
                let exports = module.exports.get_or_insert_with(HashMap::new);
                for (name, alias) in names {
                    if exports.insert(alias.clone(), name.clone()).is_some() {
                        return Err(statement.locate(tr!(script_duplicate_export, alias)));
                    }
                }
            }
        }
        scope.0.borrow_mut().exporting = module.exports.is_some();
        module.returned = self.boundary(|this| match this.block(program, &scope)? {
            Flow::Normal => Ok(Runtime::Json(Value::Null)),
            Flow::Return(value) => Ok(value),
            _ => {
                return Err(ScriptError::Execution(
                    tr!(script_loop_control_outside_loop).into(),
                ))
            }
        })?;
        for statement in program {
            if let Stmt::Export(names, _) = statement.bare() {
                for (name, _) in names {
                    if !scope.local(name) {
                        return Err(statement.locate(tr!(script_unknown_export_binding, name)));
                    }
                }
            }
        }
        Ok(Rc::new(module))
    }

    fn load(&mut self, path: &Path) -> Result<Rc<Module>, ScriptError> {
        let read_error = |e: std::io::Error| {
            let file = path.display();
            ScriptError::Execution(tr!(script_module_read_failed, file, e))
        };
        let key = fs::canonicalize(path).map_err(read_error)?;
        if let Some(module) = self.modules.cache.get(&key) {
            return Ok(module.clone());
        }
        if self.modules.loading.len() >= 32 || !self.modules.loading.insert(key.clone()) {
            let file = path.display();
            return Err(ScriptError::Execution(tr!(
                script_import_cycle_or_depth_limit,
                file
            )));
        }
        let loaded = (|| {
            self.exec.module_checkpoint()?;
            let metadata = fs::metadata(path).map_err(read_error)?;
            if !metadata.is_file() || metadata.len() > MAX_SOURCE as u64 {
                return Err(ScriptError::Execution(tr!(
                    script_module_file_size_limit,
                    MAX_SOURCE
                )));
            }
            let source = fs::read_to_string(path).map_err(read_error)?;
            let program = Parser::new(lex(&source)?).program()?;
            self.run_module(&program, Rc::new(path.to_owned()))
        })();
        self.modules.loading.remove(&key);
        let module = loaded.map_err(|e| located(e, path))?;
        self.modules.cache.insert(key, module.clone());
        Ok(module)
    }

    pub(super) fn import_into(&mut self, import: &Import, env: &Env) -> Result<Flow, ScriptError> {
        let file = env.0.borrow().file.clone().unwrap();
        let path = file.parent().unwrap_or(Path::new(".")).join(&import.path);
        let module = self.load(&path)?;
        if let Some(alias) = &import.alias {
            env.declare(alias, module.value(), true)?;
        }
        for (name, alias) in &import.bindings {
            if name == "*" {
                env.declare(alias, Runtime::Module(module.clone()), true)?;
            } else {
                if module.get(name).is_none() {
                    let file = path.display();
                    return Err(ScriptError::Execution(tr!(
                        script_named_module_missing_export,
                        file,
                        name
                    )));
                }
                env.check_name(alias)?;
                env.0
                    .borrow_mut()
                    .imports
                    .insert(alias.clone(), (module.clone(), name.clone()));
            }
        }
        Ok(Flow::Normal)
    }
}

impl Stmt {
    fn locate(&self, message: String) -> ScriptError {
        match self {
            Self::Line(line, column, _) => error(*line, *column, message),
            _ => ScriptError::Execution(message),
        }
    }
}
