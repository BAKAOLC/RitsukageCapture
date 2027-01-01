use super::*;

#[derive(Clone)]
pub(super) struct Collection {
    map: bool,
    entries: Rc<RefCell<Vec<(Value, Value)>>>,
}
impl Collection {
    pub(super) fn is_map(&self) -> bool {
        self.map
    }
    pub(super) fn create(map: bool, args: Vec<Value>) -> Result<Runtime, ScriptError> {
        let this = Self {
            map,
            entries: Default::default(),
        };
        if let Some(values) = args.into_iter().next() {
            let Value::Array(values) = values else {
                return Err(ScriptError::Execution(tr!(expected_an_array).into()));
            };
            for value in values {
                if map {
                    let Value::Array(pair) = value else {
                        return Err(ScriptError::Execution(
                            tr!(expected_a_key_value_pair).into(),
                        ));
                    };
                    this.call("set", pair)?;
                } else {
                    this.call("add", vec![value])?;
                }
            }
        }
        Ok(Runtime::Collection(this))
    }
    pub(super) fn size(&self) -> usize {
        self.entries.borrow().len()
    }
    pub(super) fn snapshot(&self) -> Value {
        let data = self.entries.borrow();
        if self.map {
            json!(&*data)
        } else {
            Value::Array(data.iter().map(|(k, _)| k.clone()).collect())
        }
    }
    pub(super) fn call(&self, name: &str, args: Vec<Value>) -> Result<Runtime, ScriptError> {
        let mut items = self.entries.borrow_mut();
        let mut args = args.into_iter();
        let key = args.next().unwrap_or_default();
        let index = items.iter().position(|(k, _)| *k == key);
        Ok(Runtime::Json(match name {
            "set" if self.map => {
                let value = args
                    .next()
                    .ok_or_else(|| ScriptError::Execution(tr!(expected_a_key_value_pair).into()))?;
                if let Some(i) = index {
                    items[i].1 = value;
                } else {
                    items.push((key, value));
                }
                return Ok(Runtime::Collection(self.clone()));
            }
            "add" if !self.map => {
                if index.is_none() {
                    items.push((key, Value::Null));
                }
                return Ok(Runtime::Collection(self.clone()));
            }
            "get" if self.map => index.map(|i| items[i].1.clone()).unwrap_or_default(),
            "has" => json!(index.is_some()),
            "delete" => json!(index.map(|i| items.remove(i)).is_some()),
            "clear" => {
                items.clear();
                Value::Null
            }
            "keys" if self.map => Value::Array(items.iter().map(|(k, _)| k.clone()).collect()),
            "values" => Value::Array(
                items
                    .iter()
                    .map(|(k, v)| if self.map { v.clone() } else { k.clone() })
                    .collect(),
            ),
            "entries" if self.map => json!(&*items),
            _ => {
                return Err(ScriptError::Execution(tr!(
                    script_unsupported_collection_method,
                    name
                )))
            }
        }))
    }
}

impl Env {
    pub(super) fn fork(&self) -> Self {
        let frame = self.0.borrow();
        Self(Rc::new(RefCell::new(Frame {
            vars: frame.vars.clone(),
            types: frame.types.clone(),
            imports: frame.imports.clone(),
            constants: frame.constants.clone(),
            parent: frame.parent.clone(),
            file: frame.file.clone(),
            exporting: frame.exporting,
        })))
    }
}

impl<E: RgScriptExecutor> Evaluator<'_, E> {
    pub(super) fn list(items: Vec<Runtime>) -> Runtime {
        Runtime::List(Array::new(items))
    }
    pub(super) fn runtime_values(
        &mut self,
        args: &[Expr],
        env: &Env,
    ) -> Result<Vec<Runtime>, ScriptError> {
        let mut items = Vec::new();
        for e in args {
            if let Expr::Spread(v) = e {
                match self.eval(v, env)? {
                    Runtime::List(list) => items.extend(list.values()),
                    Runtime::Json(Value::Array(a)) => {
                        items.extend(a.into_iter().map(Runtime::Json))
                    }
                    _ => {
                        return Err(ScriptError::Execution(
                            tr!(script_spread_requires_array).into(),
                        ))
                    }
                }
            } else {
                items.push(self.eval(e, env)?);
            }
        }
        Ok(items)
    }

    pub(super) fn object_method(
        &mut self,
        base: &Expr,
        mut obj: BTreeMap<String, Runtime>,
        name: &str,
        args: Vec<Value>,
        env: &Env,
    ) -> Result<Runtime, ScriptError> {
        let key = args.first().and_then(Value::as_str).unwrap_or_default();
        Ok(match name {
            "keys" => Self::list(
                obj.into_keys()
                    .map(|k| Runtime::Json(Value::String(k)))
                    .collect(),
            ),
            "values" => Self::list(obj.into_values().collect()),
            "entries" => Self::list(
                obj.into_iter()
                    .map(|(k, v)| Self::list(vec![Runtime::Json(Value::String(k)), v]))
                    .collect(),
            ),
            "has" => Runtime::Json(json!(obj.contains_key(key))),
            "delete" => {
                let found = obj.remove(key).is_some();
                if found {
                    self.write(base, Runtime::Record(obj), env, true)?;
                }
                Runtime::Json(json!(found))
            }
            _ => {
                return Err(ScriptError::Execution(tr!(
                    script_unknown_object_method,
                    name
                )))
            }
        })
    }
}
