use super::*;

#[derive(Clone, Debug)]
pub(super) struct Arm {
    pattern: Pattern,
    guard: Option<Expr>,
    result: Expr,
}
#[derive(Clone, Debug)]
pub(super) enum Pattern {
    Any,
    Bind(String),
    Literal(Value),
    Type(String, Option<String>),
    Relation(String, f64),
    Tag(String, Box<Pattern>),
    Object(Vec<(String, Pattern)>),
    List(Vec<Pattern>, Option<(usize, Box<Pattern>)>),
    Not(Box<Pattern>),
    And(Box<Pattern>, Box<Pattern>),
    Or(Box<Pattern>, Box<Pattern>),
}
impl Parser {
    pub(super) fn arms(&mut self) -> Result<Vec<Arm>, ScriptError> {
        self.need("{")?;
        let mut arms = Vec::new();
        while !self.take("}") {
            let pattern = self.pattern(0)?;
            let guard = self.take("when").then(|| self.expression(1)).transpose()?;
            self.need("=>")?;
            let result = self.expression(1)?;
            arms.push(Arm {
                pattern,
                guard,
                result,
            });
            if self.take("}") {
                break;
            }
            self.need(",")?;
        }
        Ok(arms)
    }
    pub(super) fn pattern(&mut self, min: u8) -> Result<Pattern, ScriptError> {
        let mut p = self.pattern_atom()?;
        while min < 2 && self.take("and") {
            p = Pattern::And(Box::new(p), Box::new(self.pattern(2)?));
        }
        while min == 0 && self.take("or") {
            let rhs = self.pattern(1)?;
            if p.names() != rhs.names() {
                return Err(self.fail(tr!(script_or_pattern_binding_mismatch)));
            }
            p = Pattern::Or(Box::new(p), Box::new(rhs));
        }
        Ok(p)
    }
    fn pattern_atom(&mut self) -> Result<Pattern, ScriptError> {
        if self.take("_") {
            return Ok(Pattern::Any);
        }
        if self.take("var") {
            return Ok(Pattern::Bind(self.ident()?));
        }
        if self.take("not") {
            let pattern = self.pattern_atom()?;
            if !pattern.names().is_empty() {
                return Err(self.fail(tr!(script_not_pattern_cannot_bind)));
            }
            return Ok(Pattern::Not(Box::new(pattern)));
        }
        if self.take("(") {
            let p = self.pattern(0)?;
            self.need(")")?;
            return Ok(p);
        }
        if self.take("{") {
            let mut fields = Vec::new();
            while !self.take("}") {
                let name = if matches!(self.current().token, Token::String(_)) {
                    self.literal_string()?
                } else {
                    self.ident()?
                };
                self.need(":")?;
                fields.push((name, self.pattern(0)?));
                if self.take("}") {
                    break;
                }
                self.need(",")?;
            }
            return Ok(Pattern::Object(fields));
        }
        if self.take("[") {
            let mut items = Vec::new();
            let mut rest = None;
            while !self.take("]") {
                if self.is("..") || self.is("...") {
                    if rest.is_some() {
                        return Err(self.fail(tr!(script_multiple_rest_patterns)));
                    }
                    let part = if self.take("...") {
                        Pattern::Bind(self.ident()?)
                    } else {
                        self.need("..")?;
                        if self.is(",") || self.is("]") {
                            Pattern::Any
                        } else {
                            self.pattern(0)?
                        }
                    };
                    rest = Some((items.len(), Box::new(part)));
                } else {
                    items.push(self.pattern(0)?);
                }
                if self.take("]") {
                    break;
                }
                self.need(",")?;
            }
            return Ok(Pattern::List(items, rest));
        }
        let op = ["<", "<=", ">", ">="].into_iter().find(|op| self.take(op));
        let negative = self.take("-");
        if let Token::Number(n) = self.current().token {
            self.at += 1;
            let v = if negative { -n } else { n };
            return Ok(match op {
                Some(op) => Pattern::Relation(op.into(), v),
                None => Pattern::Literal(json_value(&from_num(v))),
            });
        }
        if op.is_some() || negative {
            return Err(self.fail(tr!(expected_a_number_pattern)));
        }
        if matches!(self.current().token, Token::String(_)) {
            return Ok(Pattern::Literal(Value::String(self.literal_string()?)));
        }
        let kind = self.ident()?;
        Ok(match kind.as_str() {
            "null" => Pattern::Literal(Value::Null),
            "true" | "false" => Pattern::Literal(json!(kind == "true")),
            "None" => Pattern::Tag(kind, Box::new(Pattern::Any)),
            "Ok" | "Err" | "Some" => {
                self.need("(")?;
                let inside = self.pattern(0)?;
                self.need(")")?;
                Pattern::Tag(kind, Box::new(inside))
            }
            _ => {
                let name = if matches!(&self.current().token,Token::Ident(n) if !matches!(n.as_str(),"when"|"and"|"or"|"switch"))
                {
                    Some(self.ident()?)
                } else {
                    None
                };
                Pattern::Type(kind, name)
            }
        })
    }
}

type Captures = Vec<(String, Runtime)>;
impl Pattern {
    fn names(&self) -> HashSet<&str> {
        let mut names = HashSet::new();
        match self {
            Self::Bind(n) | Self::Type(_, Some(n)) => {
                names.insert(n.as_str());
            }
            Self::Tag(_, p) => names.extend(p.names()),
            Self::And(a, b) | Self::Or(a, b) => {
                names.extend(a.names());
                names.extend(b.names());
            }
            Self::Object(fields) => {
                for (_, field) in fields {
                    names.extend(field.names());
                }
            }
            Self::List(items, rest) => {
                for item in items {
                    names.extend(item.names());
                }
                if let Some((_, p)) = rest {
                    names.extend(p.names());
                }
            }
            _ => (),
        }
        names
    }
    pub(super) fn capture(&self, v: &Runtime) -> Option<Captures> {
        let mut bindings = Vec::new();
        self.test(v, &mut bindings).then_some(bindings)
    }
    fn test(&self, v: &Runtime, bindings: &mut Captures) -> bool {
        match self {
            Self::Any => true,
            Self::Bind(n) => {
                bindings.push((n.clone(), v.clone()));
                true
            }
            Self::Literal(value) => matches!(v,Runtime::Json(actual) if value==actual),
            Self::Type(kind, name) => {
                if !is_type(v, kind) {
                    return false;
                }
                if let Some(n) = name {
                    bindings.push((n.clone(), v.clone()));
                }
                true
            }
            Self::Relation(op, rhs) => {
                let Runtime::Json(Value::Number(n)) = v else {
                    return false;
                };
                n.as_f64().is_some_and(|x| match op.as_str() {
                    "<" => x < *rhs,
                    "<=" => x <= *rhs,
                    ">" => x > *rhs,
                    _ => x >= *rhs,
                })
            }
            Self::Tag(tag, p) => {
                let Some((variant, value)) = Variant::read(v) else {
                    return false;
                };
                matches!(
                    (tag.as_str(), variant),
                    ("Ok", Variant::Ok)
                        | ("Err", Variant::Err)
                        | ("Some", Variant::Some)
                        | ("None", Variant::None)
                ) && p.test(value, bindings)
            }
            Self::Object(fields) => fields.iter().all(|(key, p)| {
                let field = match v {
                    Runtime::Module(module) => module.get(key),
                    Runtime::Record(o) => o.get(key).cloned(),
                    Runtime::Json(Value::Object(o)) => o.get(key).cloned().map(Runtime::Json),
                    _ => None,
                };
                field.is_some_and(|f| p.test(&f, bindings))
            }),
            Self::List(items, rest) => {
                let string = matches!(v, Runtime::Json(Value::String(_)));
                let values: Vec<_> = match v {
                    Runtime::Json(Value::Array(a)) => {
                        a.iter().cloned().map(Runtime::Json).collect()
                    }
                    Runtime::Json(Value::String(s)) => {
                        s.chars().map(|c| Runtime::Json(json!(c))).collect()
                    }
                    Runtime::List(a) => a.values(),
                    _ => return false,
                };
                let Some(extra) = values.len().checked_sub(items.len()) else {
                    return false;
                };
                if extra > 0 && rest.is_none() {
                    return false;
                }
                let pos = if let Some((pos, p)) = rest {
                    let matched = &values[*pos..*pos + extra];
                    let middle = if string {
                        Runtime::Json(Value::String(
                            matched
                                .iter()
                                .map(|c| display_value(&json_value(c)))
                                .collect(),
                        ))
                    } else {
                        Runtime::List(Array::new(matched.to_vec()))
                    };
                    if !p.test(&middle, bindings) {
                        return false;
                    }
                    *pos
                } else {
                    items.len()
                };
                items.iter().enumerate().all(|(i, item)| {
                    item.test(&values[if i < pos { i } else { i + extra }], bindings)
                })
            }
            Self::Not(p) => !p.test(v, bindings),
            Self::And(a, b) => a.test(v, bindings) && b.test(v, bindings),
            Self::Or(a, b) => {
                let old = bindings.len();
                if a.test(v, bindings) {
                    true
                } else {
                    bindings.truncate(old);
                    b.test(v, bindings)
                }
            }
        }
    }
}
pub(super) fn is_type(v: &Runtime, kind: &str) -> bool {
    match kind {
        "number" => matches!(v, Runtime::Json(Value::Number(_))),
        "string" => matches!(v, Runtime::Json(Value::String(_))),
        "boolean" => matches!(v, Runtime::Json(Value::Bool(_))),
        "null" | "void" => matches!(v, Runtime::Json(Value::Null)),
        "array" => matches!(v, Runtime::List(_) | Runtime::Json(Value::Array(_))),
        "object" => matches!(v, Runtime::Json(Value::Object(_)) | Runtime::Record(_)),
        "function" => matches!(v, Runtime::Function(_) | Runtime::Native(..)),
        "Map" | "Set" => matches!(v,Runtime::Collection(c) if c.is_map()==(kind=="Map")),
        "Result" | "Option" => Variant::read(v)
            .is_some_and(|(k, _)| (k.family() == Family::Result) == (kind == "Result")),
        "any" | "unknown" => true,
        _ => false,
    }
}
impl Env {
    fn with_captures(&self, bindings: Captures) -> Result<Self, ScriptError> {
        if bindings.is_empty() {
            return Ok(self.clone());
        }
        let local = Self::new(Some(self.clone()));
        for (name, value) in bindings {
            local.declare(&name, value, true)?;
        }
        Ok(local)
    }
}
impl<E: RgScriptExecutor> Evaluator<'_, E> {
    pub(super) fn condition(&mut self, expr: &Expr, env: &Env) -> Result<Option<Env>, ScriptError> {
        match expr {
            Expr::Is(input, pat) => {
                let value = self.eval(input, env)?;
                pat.capture(&value)
                    .map(|bindings| env.with_captures(bindings))
                    .transpose()
            }
            Expr::Binary(op, l, r) if matches!(op.as_str(), "&&" | "and") => {
                let Some(local) = self.condition(l, env)? else {
                    return Ok(None);
                };
                self.condition(r, &local)
            }
            _ => Ok(truth(&self.eval(expr, env)?).then(|| env.clone())),
        }
    }
    pub(super) fn choose(
        &mut self,
        value: &Runtime,
        arms: &[Arm],
        env: &Env,
    ) -> Result<Runtime, ScriptError> {
        for arm in arms {
            if let Some(bindings) = arm.pattern.capture(value) {
                let mut local = env.with_captures(bindings)?;
                if let Some(guard) = &arm.guard {
                    let Some(bound) = self.condition(guard, &local)? else {
                        continue;
                    };
                    local = bound;
                }
                return self.eval(&arm.result, &local);
            }
        }
        Err(ScriptError::Execution(tr!(no_matching_switch_arm).into()))
    }
}
