use super::*;
use std::fmt;

pub(super) type Annotation = Option<Arc<Type>>;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(super) enum Type {
    Named(String),
    Array(Arc<Type>),
    Optional(Arc<Type>),
    Union(Arc<Type>, Arc<Type>),
    Result(Arc<Type>, Arc<Type>),
    Option(Arc<Type>),
}
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(s) => f.write_str(s),
            Self::Union(a, b) => write!(f, "{a}|{b}"),
            Self::Optional(t) | Self::Array(t) => {
                if matches!(&**t, Self::Union(..)) {
                    write!(f, "({t})")?;
                } else {
                    write!(f, "{t}")?;
                }
                f.write_str(if matches!(self, Self::Array(_)) {
                    "[]"
                } else {
                    "?"
                })
            }
            Self::Result(t, e) => write!(f, "Result<{t},{e}>"),
            Self::Option(t) => write!(f, "Option<{t}>"),
        }
    }
}

impl Parser {
    pub(super) fn annotation(&mut self) -> Result<Annotation, ScriptError> {
        self.take(":").then(|| self.type_name()).transpose()
    }
    fn type_name(&mut self) -> Result<Arc<Type>, ScriptError> {
        let mut ty = if self.take("(") {
            let inner = self.type_name()?;
            self.need(")")?;
            inner
        } else {
            let name = self.ident()?;
            if self.take("<") {
                let first = self.type_name()?;
                let generic = match name.as_str() {
                    "Option" => Type::Option(first),
                    "Result" => {
                        self.need(",")?;
                        Type::Result(first, self.type_name()?)
                    }
                    _ => return Err(self.fail(tr!(unsupported_generic_type))),
                };
                // No whitespace is required between the closing > and an assignment.
                if self.is(">=") {
                    self.tokens[self.at].token = Token::Symbol("=".into());
                    self.tokens[self.at].column += 1;
                } else {
                    self.need(">")?;
                }
                Arc::new(generic)
            } else {
                Arc::new(Type::Named(name))
            }
        };
        loop {
            if self.take("[") {
                self.need("]")?;
                ty = Arc::new(Type::Array(ty));
            } else if self.take("?") {
                ty = Arc::new(Type::Optional(ty));
            } else {
                break;
            }
        }
        if self.take("|") {
            ty = Arc::new(Type::Union(ty, self.type_name()?));
        }
        Ok(ty)
    }

    // Recognize a typed arrow without parsing a parenthesized expression twice.
    pub(super) fn is_arrow(&self) -> bool {
        let mut depth = 0;
        for (i, token) in self.tokens.iter().enumerate().skip(self.at) {
            let Token::Symbol(s) = &token.token else {
                continue;
            };
            match s.as_str() {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth != 0 {
                        continue;
                    }
                    let tail = &self.tokens[i + 1..];
                    if matches!(&tail[0].token, Token::Symbol(s) if s=="=>") {
                        return true;
                    }
                    if !matches!(&tail[0].token,Token::Symbol(s) if s==":") {
                        return false;
                    }
                    for item in &tail[1..] {
                        match &item.token {
                            Token::Symbol(s) if s == "=>" => return true,
                            Token::Ident(_) => (),
                            Token::Symbol(s)
                                if matches!(
                                    s.as_str(),
                                    "(" | ")" | "[" | "]" | "?" | "<" | ">" | "|" | ","
                                ) =>
                            {
                                ()
                            }
                            _ => break,
                        }
                    }
                    return false;
                }
                _ => (),
            }
        }
        false
    }
}

// Type checks stage array restrictions. A failed union branch or one invalid
// argument to push must not leave an unrelated array permanently constrained.
type Pending = Vec<(Array, Arc<Type>)>;

#[derive(Clone)]
pub(super) struct Array(Rc<RefCell<ArrayState>>);
struct ArrayState {
    items: Vec<Runtime>,
    elements: Vec<Arc<Type>>,
}

impl Array {
    pub(super) fn new(items: Vec<Runtime>) -> Self {
        Self(Rc::new(RefCell::new(ArrayState {
            items,
            elements: vec![],
        })))
    }
    pub(super) fn values(&self) -> Vec<Runtime> {
        self.0.borrow().items.clone()
    }
    pub(super) fn json(&self) -> Value {
        Value::Array(self.0.borrow().items.iter().map(json_value).collect())
    }
    pub(super) fn len(&self) -> usize {
        self.0.borrow().items.len()
    }
    pub(super) fn get(&self, i: usize) -> Option<Runtime> {
        self.0.borrow().items.get(i).cloned()
    }
    fn contains_array(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
            || self
                .0
                .borrow()
                .items
                .iter()
                .any(|v| v.contains_array(other))
    }
    fn validate(&self, items: &[Runtime]) -> Result<(), ScriptError> {
        let mut staged = vec![];
        {
            let state = self.0.borrow();
            for v in items {
                if v.contains_array(self) {
                    return Err(ScriptError::Execution(
                        tr!(script_array_self_reference).into(),
                    ));
                }
                for ty in &state.elements {
                    if !ty.accepts(v, &mut staged) {
                        return Err(ty.mismatch(tr!(array_element)));
                    }
                }
            }
        }
        Self::apply(staged);
        Ok(())
    }
    fn apply(staged: Pending) {
        for (array, ty) in staged {
            let mut data = array.0.borrow_mut();
            if !data.elements.contains(&ty) {
                data.elements.push(ty);
            }
        }
    }
    pub(super) fn set(&self, index: &Value, value: Runtime) -> Result<(), ScriptError> {
        let i = index
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < self.len())
            .ok_or_else(|| ScriptError::Execution(tr!(array_index_out_of_bounds).into()))?;
        self.validate(std::slice::from_ref(&value))?;
        self.0.borrow_mut().items[i] = value;
        Ok(())
    }
    pub(super) fn change(&self, name: &str, items: Vec<Runtime>) -> Result<Runtime, ScriptError> {
        if matches!(name, "push" | "unshift") {
            self.validate(&items)?;
        }
        let mut data = self.0.borrow_mut();
        let list = &mut data.items;
        Ok(match name {
            "push" => {
                list.extend(items);
                from_num(list.len() as f64)
            }
            "unshift" => {
                list.splice(..0, items);
                from_num(list.len() as f64)
            }
            "pop" => list.pop().unwrap_or(Runtime::Json(Value::Null)),
            "shift" if !list.is_empty() => list.remove(0),
            "reverse" => {
                list.reverse();
                Runtime::List(self.clone())
            }
            _ => Runtime::Json(Value::Null),
        })
    }
}

impl Runtime {
    pub(super) fn into_fields(self) -> Result<BTreeMap<String, Runtime>, ScriptError> {
        match self {
            Self::Record(fields) => Ok(fields),
            Self::Json(Value::Object(fields)) => Ok(fields
                .into_iter()
                .map(|(k, v)| (k, Self::from_json(v)))
                .collect()),
            Self::Module(_) => Err(ScriptError::Execution(
                tr!(script_read_only_module_exports).into(),
            )),
            _ => Err(ScriptError::Execution(tr!(expected_an_object).into())),
        }
    }
    fn contains_array(&self, other: &Array) -> bool {
        match self {
            Self::Record(fields) => fields.values().any(|v| v.contains_array(other)),
            Self::List(array) => array.contains_array(other),
            Self::Outcome(_, v) => v.contains_array(other),
            _ => false,
        }
    }
    pub(super) fn normalized(self) -> Self {
        match self {
            Self::Json(v) => Self::from_json(v),
            v => v,
        }
    }
    pub(super) fn from_json(v: Value) -> Self {
        match v {
            Value::Array(items) => {
                Self::List(Array::new(items.into_iter().map(Self::from_json).collect()))
            }
            Value::Object(mut obj)
                if obj.len() == 2 && obj.get("ok").is_some_and(Value::is_boolean) =>
            {
                let (kind, key) = if obj["ok"] == true {
                    (Variant::Ok, "value")
                } else {
                    (Variant::Err, "error")
                };
                if let Some(value) = obj.remove(key) {
                    kind.with(Self::from_json(value))
                } else {
                    Self::Json(Value::Object(obj))
                }
            }
            Value::Object(obj) => Self::Record(
                obj.into_iter()
                    .map(|(k, v)| (k, Self::from_json(v)))
                    .collect(),
            ),
            other => Self::Json(other),
        }
    }
}

impl Type {
    fn field(ty: &str) -> Self {
        if let Some((a, b)) = ty.split_once('|') {
            Self::Union(Arc::new(Self::field(a)), Arc::new(Self::field(b)))
        } else if let Some(t) = ty.strip_suffix('?') {
            Self::Optional(Arc::new(Self::field(t)))
        } else if let Some(t) = ty.strip_suffix("[]") {
            Self::Array(Arc::new(Self::field(t)))
        } else {
            Self::Named(ty.into())
        }
    }
    fn mismatch(&self, name: &str) -> ScriptError {
        ScriptError::Execution(tr!(script_type_mismatch, name, self))
    }
    pub(super) fn enforce(&self, value: &Runtime, name: &str) -> Result<(), ScriptError> {
        let mut staged = vec![];
        if !self.accepts(value, &mut staged) {
            return Err(self.mismatch(name));
        }
        Array::apply(staged);
        Ok(())
    }
    fn accepts(&self, value: &Runtime, pending: &mut Pending) -> bool {
        match self {
            Self::Named(name) => {
                if let Runtime::Record(fields) = value {
                    if let Some(schema) = schemas::fields(name) {
                        return schema.iter().all(|&(field, ty, optional)| {
                            match fields.get(field) {
                                Some(v) => Self::field(ty).accepts(v, pending),
                                None => optional,
                            }
                        });
                    }
                }
                matches_named(value, name)
            }
            Self::Optional(t) => {
                matches!(value, Runtime::Json(Value::Null)) || t.accepts(value, pending)
            }
            Self::Union(a, b) => {
                let checkpoint = pending.len();
                if a.accepts(value, pending) {
                    true
                } else {
                    pending.truncate(checkpoint);
                    b.accepts(value, pending)
                }
            }
            Self::Array(element) => {
                let Runtime::List(array) = value else {
                    return false;
                };
                if !array
                    .0
                    .borrow()
                    .items
                    .iter()
                    .all(|item| element.accepts(item, pending))
                {
                    return false;
                }
                pending.push((array.clone(), element.clone()));
                true
            }
            Self::Result(t, e) => match Variant::read(value) {
                Some((Variant::Ok, v)) => t.accepts(v, pending),
                Some((Variant::Err, v)) => e.accepts(v, pending),
                _ => false,
            },
            Self::Option(t) => match Variant::read(value) {
                Some((Variant::Some, v)) => t.accepts(v, pending),
                Some((Variant::None, _)) => true,
                _ => false,
            },
        }
    }
}

pub(super) fn matches_named(v: &Runtime, name: &str) -> bool {
    if patterns::is_type(v, name) {
        return true;
    }
    match v {
        Runtime::Json(Value::String(value)) => {
            schemas::variants(name).iter().any(|(member, literal)| {
                value == member
                    || value == literal
                    || value.strip_prefix(name).and_then(|s| s.strip_prefix('.')) == Some(*member)
            })
        }
        _ => false,
    }
}
