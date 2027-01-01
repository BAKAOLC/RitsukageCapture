use super::*;

#[derive(Debug, Clone)]
pub(super) enum Binding {
    Name(String),
    Object(Vec<(String, Param)>),
    Array(Vec<Option<Param>>),
}
impl Binding {
    pub(super) fn each_name(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Name(n) => visit(n),
            Self::Object(fields) => {
                for (_, p) in fields {
                    p.binding.each_name(visit);
                }
            }
            Self::Array(items) => {
                for p in items.iter().flatten() {
                    p.binding.each_name(visit);
                }
            }
        }
    }
}
impl Parser {
    pub(super) fn binding(&mut self) -> Result<Binding, ScriptError> {
        if self.take("{") {
            let mut fields = Vec::new();
            while !self.take("}") {
                let rest = self.take("...");
                let key = self.ident()?;
                let binding = if !rest && self.take(":") {
                    self.binding()?
                } else {
                    Binding::Name(key.clone())
                };
                let default = if !rest && self.take("=") {
                    Some(self.expression(1)?)
                } else {
                    None
                };
                fields.push((
                    key,
                    Param {
                        binding,
                        ty: None,
                        default,
                        rest,
                    },
                ));
                if self.take("}") {
                    break;
                }
                self.need(",")?;
                if rest {
                    return Err(self.fail(tr!(script_rest_parameter_not_last)));
                }
            }
            Ok(Binding::Object(fields))
        } else if self.take("[") {
            let mut items = Vec::new();
            while !self.take("]") {
                if self.take(",") {
                    items.push(None);
                    continue;
                }
                let p = self.param()?;
                let rest = p.rest;
                items.push(Some(p));
                if self.take("]") {
                    break;
                }
                self.need(",")?;
                if rest {
                    return Err(self.fail(tr!(script_rest_parameter_not_last)));
                }
            }
            Ok(Binding::Array(items))
        } else {
            Ok(Binding::Name(self.ident()?))
        }
    }
}

impl Env {
    pub(super) fn local(&self, name: &str) -> bool {
        let frame = self.0.borrow();
        frame.vars.contains_key(name) || frame.imports.contains_key(name)
    }
    pub(super) fn check_name(&self, name: &str) -> Result<(), ScriptError> {
        if self.local(name) {
            return Err(ScriptError::Execution(tr!(script_duplicate_binding, name)));
        }
        Ok(())
    }
    pub(super) fn declare(
        &self,
        name: &str,
        value: Runtime,
        constant: bool,
    ) -> Result<(), ScriptError> {
        self.check_name(name)?;
        let mut frame = self.0.borrow_mut();
        frame.vars.insert(name.into(), value);
        if constant {
            frame.constants.insert(name.into());
        }
        Ok(())
    }
    pub(super) fn update(
        &self,
        name: &str,
        value: Runtime,
        mutating: bool,
    ) -> Result<(), ScriptError> {
        let mut frame = self.0.borrow_mut();
        if frame.imports.contains_key(name) || (frame.constants.contains(name) && !mutating) {
            return Err(ScriptError::Execution(tr!(script_read_only_binding, name)));
        }
        if let Some(ty) = frame.types.get(name) {
            ty.enforce(&value, name)?;
        }
        if let Some(previous) = frame.vars.get_mut(name) {
            *previous = value;
            Ok(())
        } else if let Some(parent) = &frame.parent {
            parent.update(name, value, mutating)
        } else {
            Err(ScriptError::Execution(tr!(script_undefined_name, name)))
        }
    }
}
impl<E: RgScriptExecutor> Evaluator<'_, E> {
    pub(super) fn bind_param(
        &mut self,
        local: &Env,
        param: &Param,
        arg: Option<Runtime>,
        constant: bool,
    ) -> Result<(), ScriptError> {
        let value = match (arg, &param.default) {
            (Some(value), _) => value,
            (None, Some(expr)) => self.eval(expr, local)?,
            _ => {
                return Err(ScriptError::Execution(
                    tr!(script_missing_argument_or_member).into(),
                ))
            }
        };
        self.bind_typed(local, &param.binding, value, constant, &param.ty)
    }
    pub(super) fn bind_typed(
        &mut self,
        local: &Env,
        binding: &Binding,
        value: Runtime,
        constant: bool,
        ty: &Annotation,
    ) -> Result<(), ScriptError> {
        if let Some(ty) = ty {
            let name = if let Binding::Name(n) = binding {
                local.check_name(n)?;
                n.as_str()
            } else {
                tr!(destructured_value)
            };
            ty.enforce(&value, name)?;
            if let Binding::Name(name) = binding {
                local.0.borrow_mut().types.insert(name.clone(), ty.clone());
            }
        }
        self.bind_value(local, binding, value, constant)
    }
    pub(super) fn bind_value(
        &mut self,
        local: &Env,
        binding: &Binding,
        value: Runtime,
        constant: bool,
    ) -> Result<(), ScriptError> {
        match binding {
            Binding::Name(name) => local.declare(name, value, constant),
            Binding::Object(fields) => {
                for (key, p) in fields {
                    let item = if p.rest {
                        let mut fields_map = value.clone().into_fields()?;
                        for (name, field) in fields {
                            if !field.rest {
                                fields_map.remove(name);
                            }
                        }
                        Some(Runtime::Record(fields_map))
                    } else {
                        match &value {
                            Runtime::Module(module) => module.get(key),
                            Runtime::Record(o) => o.get(key).cloned(),
                            Runtime::Json(Value::Object(o)) => {
                                o.get(key).cloned().map(Runtime::from_json)
                            }
                            _ => {
                                return Err(ScriptError::Execution(tr!(expected_an_object).into()))
                            }
                        }
                    };
                    self.bind_param(local, p, item, constant)?;
                }
                Ok(())
            }
            Binding::Array(items) => {
                let Runtime::List(values) = value else {
                    return Err(ScriptError::Execution(tr!(expected_an_array).into()));
                };
                let values = values.values();
                for (i, p) in items.iter().enumerate() {
                    if let Some(p) = p {
                        let arg = if p.rest {
                            Some(Self::list(values.get(i..).unwrap_or_default().to_vec()))
                        } else {
                            values.get(i).cloned()
                        };
                        self.bind_param(local, p, arg, constant)?;
                    }
                }
                Ok(())
            }
        }
    }
}
