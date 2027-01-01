use super::*;

#[derive(Clone, Debug)]
pub(super) struct Handler {
    body: Stmt,
    catch: Option<(Option<String>, Stmt)>,
    finally: Option<Stmt>,
}

impl Parser {
    pub(super) fn handler(&mut self) -> Result<Stmt, ScriptError> {
        let body = self.statement()?;
        let catch = if self.take("catch") {
            let name = if self.take("(") {
                let n = self.ident()?;
                self.need(")")?;
                Some(n)
            } else {
                None
            };
            Some((name, self.statement()?))
        } else {
            None
        };
        let finally = self.take("finally").then(|| self.statement()).transpose()?;
        if catch.is_none() && finally.is_none() {
            return Err(self.fail(tr!(script_expected_catch_or_finally)));
        }
        Ok(Stmt::Try(Box::new(Handler {
            body,
            catch,
            finally,
        })))
    }
}

// Unwinding keeps the original value separate from the public diagnostic.
// A catch can intercept a throw, while ? only stops at a call boundary.
pub(super) enum Interrupt {
    Throw(Runtime),
    Return(Runtime),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Family {
    Result,
    Option,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Variant {
    Ok,
    Err,
    Some,
    None,
}

impl Variant {
    pub(super) fn read(v: &Runtime) -> Option<(Self, &Runtime)> {
        if let Runtime::Outcome(kind, item) = v {
            Some((*kind, item.as_ref()))
        } else {
            None
        }
    }
    pub(super) fn with(self, value: Runtime) -> Runtime {
        Runtime::Outcome(self, Rc::new(value))
    }
    pub(super) fn json(self, value: &Runtime) -> Value {
        let value = json_value(value);
        match self {
            Self::Ok => json!({"ok":true, "value":value}),
            Self::Err => json!({"ok":false,"error":value}),
            Self::Some => json!({"some":true,"value":value}),
            Self::None => json!({"some":false}),
        }
    }
    pub(super) fn family(self) -> Family {
        match self {
            Self::Ok | Self::Err => Family::Result,
            _ => Family::Option,
        }
    }
    fn success(self) -> bool {
        matches!(self, Self::Ok | Self::Some)
    }
    pub(super) fn method(self, name: &str) -> bool {
        match name {
            "mapErr" => self.family() == Family::Result,
            "okOr" => self.family() == Family::Option,
            "unwrapOr" | "unwrapOrElse" | "map" | "andThen" | "orElse" => true,
            _ => false,
        }
    }
    pub(super) fn member(self, value: &Runtime, name: &str) -> Result<Runtime, ScriptError> {
        Ok(Runtime::Json(match name {
            "value" if self.success() => return Ok(value.clone()),
            "error" if self == Self::Err => return Ok(value.clone()),
            "isOk" | "ok" if self.family() == Family::Result => json!(self == Self::Ok),
            "isErr" if self.family() == Family::Result => json!(self == Self::Err),
            "isSome" if self.family() == Family::Option => json!(self == Self::Some),
            "isNone" if self.family() == Family::Option => json!(self == Self::None),
            _ => {
                return Err(ScriptError::Execution(tr!(
                    script_result_missing_member,
                    name
                )))
            }
        }))
    }
}

impl<E: RgScriptExecutor> Evaluator<'_, E> {
    pub(super) fn handle(&mut self, handler: &Handler, env: &Env) -> Result<Flow, ScriptError> {
        let mut result = self.exec_stmt(&handler.body, env);
        if let (Err(err), Some((name, body))) = (&result, &handler.catch) {
            if !self.exec.cancelled() && !matches!(self.pending, Some(Interrupt::Return(_))) {
                let local = Env::new(Some(env.clone()));
                let thrown = self.thrown(err);
                if let Some(name) = name {
                    local.define(name.clone(), thrown);
                }
                result = self.exec_stmt(body, &local);
            }
        }
        if let Some(finally) = &handler.finally {
            if !self.exec.cancelled() {
                let pending = self.pending.take();
                match self.exec_stmt(finally, env)? {
                    Flow::Normal => self.pending = pending,
                    flow => return Ok(flow),
                }
            }
        }
        result
    }

    fn thrown(&mut self, err: &ScriptError) -> Runtime {
        if let Some(Interrupt::Throw(v)) = self.pending.take() {
            v
        } else {
            Runtime::Json(Value::String(match err {
                ScriptError::Execution(msg) => msg.clone(),
                ScriptError::Diagnostic(diagnostic) => diagnostic.to_string(),
                _ => err.to_string(),
            }))
        }
    }

    pub(super) fn callback(&mut self, args: &[Expr], env: &Env) -> Result<Runtime, ScriptError> {
        let e = args
            .first()
            .ok_or_else(|| ScriptError::Execution(tr!(expected_one_argument).into()))?;
        self.eval(e, env)
    }

    pub(super) fn attempt(&mut self, callback: Runtime, env: &Env) -> Result<Runtime, ScriptError> {
        match self.call(callback, vec![], env) {
            Ok(v) => Ok(Variant::Ok.with(v)),
            Err(err) if self.exec.cancelled() => Err(err),
            Err(err) => Ok(Variant::Err.with(self.thrown(&err))),
        }
    }

    pub(super) fn outcome_method(
        &mut self,
        kind: Variant,
        value: &Runtime,
        name: &str,
        args: &[Expr],
        env: &Env,
    ) -> Result<Runtime, ScriptError> {
        let arg = self.callback(args, env)?;
        let success = kind.success();
        match name {
            "unwrapOr" => return Ok(if success { value.clone() } else { arg }),
            "okOr" => {
                return Ok(if success {
                    Variant::Ok.with(value.clone())
                } else {
                    Variant::Err.with(arg)
                })
            }
            "unwrapOrElse" if success => return Ok(value.clone()),
            "map" | "andThen" if !success => return Ok(kind.with(value.clone())),
            "mapErr" | "orElse" if success => return Ok(kind.with(value.clone())),
            _ => (),
        }
        let args = if kind == Variant::None {
            vec![]
        } else {
            vec![value.clone()]
        };
        let result = self.invoke(arg, args)?;
        match name {
            "map" | "mapErr" => Ok(kind.with(result)),
            "andThen" | "orElse"
                if !Variant::read(&result).is_some_and(|(v, _)| v.family() == kind.family()) =>
            {
                Err(Self::wrong_family(kind.family()))
            }
            _ => Ok(result),
        }
    }

    fn wrong_family(expected: Family) -> ScriptError {
        let ty = if expected == Family::Result {
            "Result"
        } else {
            "Option"
        };
        ScriptError::Execution(tr!(script_return_type_mismatch, ty))
    }

    pub(super) fn propagate(&mut self, value: Runtime) -> Result<Runtime, ScriptError> {
        let Some((kind, payload)) = Variant::read(&value) else {
            return Err(ScriptError::Execution(
                tr!(script_propagation_requires_result_or_option).into(),
            ));
        };
        if self
            .propagating
            .is_some_and(|family| family != kind.family())
        {
            return Err(ScriptError::Execution(
                tr!(script_mixed_propagation_types).into(),
            ));
        }
        self.propagating = Some(kind.family());
        if kind.success() {
            Ok(payload.clone())
        } else {
            let msg = display_value(&json_value(payload));
            self.pending = Some(Interrupt::Return(value));
            Err(ScriptError::Execution(msg))
        }
    }

    pub(super) fn boundary(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<Runtime, ScriptError>,
    ) -> Result<Runtime, ScriptError> {
        let outer = self.propagating.take();
        let result = run(self);
        let expected = std::mem::replace(&mut self.propagating, outer);
        if matches!(self.pending, Some(Interrupt::Return(_))) {
            if let Some(Interrupt::Return(value)) = self.pending.take() {
                return Ok(value);
            }
        }
        let value = result?;
        if let Some(family) = expected {
            if !Variant::read(&value).is_some_and(|(v, _)| v.family() == family) {
                return Err(Self::wrong_family(family));
            }
        }
        Ok(value)
    }
}
