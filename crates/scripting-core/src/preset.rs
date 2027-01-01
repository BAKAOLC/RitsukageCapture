use super::*;
use serde_json::json;

#[derive(Clone, Debug, Default)]
pub struct Preset {
    pub name: String,
    pub process: Option<String>,
    pub title: Option<String>,
    pub source_window: bool,
    pub area: Option<Area>,
    pub record: Map<String, Value>,
    pub save: Vec<(String, String)>,
    pub follow: Option<bool>,
    pub layout: Option<Layout>,
    pub missing: Missing,
}

impl Parser {
    pub(super) fn fail(&self, msg: &str) -> ScriptError {
        error(self.current().line, self.current().column, msg)
    }
    pub(super) fn literal_string(&mut self) -> Result<String, ScriptError> {
        if let Token::String(s) = self.current().token.clone() {
            self.at += 1;
            Ok(s)
        } else {
            Err(self.fail(tr!(expected_a_string)))
        }
    }
    fn record_enum(&mut self, namespace: &str) -> Result<Value, ScriptError> {
        let Token::Ident(member) = &self.current().token else {
            return Err(self.fail(&tr!(script_expected_enum_member, namespace)));
        };
        let value = enum_literal(namespace, member).map_err(|msg| self.fail(&msg))?;
        self.at += 1;
        Ok(Value::String(value.into()))
    }
    fn preset(&mut self) -> Result<(Preset, Vec<Stmt>), ScriptError> {
        self.constants.clear();
        self.need("preset")?;
        let mut preset = Preset {
            name: self.literal_string()?,
            ..Default::default()
        };
        let mut statements = Vec::new();
        let mut script = false;
        self.need("{")?;
        while !self.take("}") {
            if self.take("script") {
                if script {
                    return Err(self.fail(tr!(script_duplicate_preset_block)));
                }
                self.need("{")?;
                script = true;
                while !self.take("}") {
                    statements.push(self.statement()?);
                }
            } else if self.take("window") {
                while !self.take(";") {
                    if self.take("process") {
                        preset.process = Some(self.literal_string()?)
                    } else if self.take("title") {
                        preset.title = Some(self.literal_string()?)
                    } else {
                        return Err(self.fail(tr!(script_layout_window_selector_required)));
                    }
                }
            } else if self.take("source") {
                preset.source_window = if self.take("window") {
                    true
                } else {
                    self.need("screen")?;
                    false
                };
                self.need(";")?;
            } else if self.take("follow") {
                preset.follow = Some(if self.take("true") {
                    true
                } else {
                    self.need("false")?;
                    false
                });
                self.need(";")?;
            } else if self.take("area") {
                preset.area = Some(self.area()?);
            } else if self.take("layout") {
                preset.layout = Some(self.layout(&preset)?);
            } else if self.take("missing") {
                preset.missing = self.missing()?;
            } else if self.take("record") {
                self.need("{")?;
                while !self.take("}") {
                    let key = self.ident()?;
                    let val = match key.as_str() {
                        "fps" | "scale" => {
                            let Token::Number(n) = self.current().token else {
                                return Err(self.fail(tr!(script_recording_integers_required)));
                            };
                            if !(1.0..=100.0).contains(&n) || n.fract() != 0.0 {
                                return Err(self.fail(tr!(script_frame_rate_and_scale_range)));
                            }
                            self.at += 1;
                            json!(n as u32)
                        }
                        "format" => self.record_enum("OutputFormat")?,
                        "quality" => self.record_enum("GifQuality")?,
                        "color" => self.record_enum("OutputColorMode")?,
                        "toneMap" => self.record_enum("HdrToneMapMode")?,
                        "cursor" | "copy" | "sound" | "ffmpeg" => {
                            if self.take("true") {
                                json!(true)
                            } else {
                                self.need("false")?;
                                json!(false)
                            }
                        }
                        _ => return Err(self.fail(&tr!(script_unknown_recording_setting, key))),
                    };
                    preset.record.insert(key, val);
                    self.need(";")?;
                }
            } else if self.take("save") {
                self.need("to")?;
                let dir = self.literal_string()?;
                let file = if self.take("as") {
                    self.literal_string()?
                } else {
                    "{preset}-{timestamp}.{ext}".into()
                };
                if file.contains(['/', '\\']) {
                    return Err(self.fail(tr!(script_filename_contains_separator)));
                }
                self.need(";")?;
                preset.save.push((dir, file));
            } else if self.is("const") || self.is("let") || self.is("fn") {
                let declaration = self.statement()?;
                if let Stmt::Line(_, _, stmt) = &declaration {
                    if let Stmt::Let(Binding::Name(name), Expr::Number(n), ..) = &**stmt {
                        self.constants.insert(name.clone(), *n);
                    }
                }
                statements.push(declaration);
            } else {
                return Err(self.fail(&tr!(
                    script_unsupported_preset_declaration,
                    self.current().token
                )));
            }
        }
        if preset.source_window && preset.area.as_ref().is_some_and(|a| a.kind == "screen") {
            return Err(self.fail(tr!(script_window_screen_coordinates_unsupported)));
        }
        if preset
            .area
            .as_ref()
            .is_some_and(|a| a.kind == "client" || a.kind == "window")
            || preset.source_window
        {
            if [preset.process.as_deref(), preset.title.as_deref()]
                .into_iter()
                .all(|value| value.is_none_or(|v| v.trim_matches('*').is_empty()))
            {
                return Err(self.fail(tr!(script_preset_window_selector_required)));
            }
        }
        if !script {
            return Err(self.fail(tr!(missing_script_block)));
        }
        Ok((preset, statements))
    }
}

type Program = (Preset, Vec<Stmt>);
fn parse(source: &str) -> Result<Vec<Program>, ScriptError> {
    let mut p = Parser::new(lex(source)?);
    let mut programs: Vec<Program> = Vec::new();
    if p.is("preset") {
        while !matches!(p.current().token, Token::Eof) {
            let (preset, stmts) = p.preset()?;
            if programs.iter().any(|v| v.0.name == preset.name) {
                return Err(p.fail(tr!(duplicate_preset_name)));
            }
            programs.push((preset, stmts));
        }
    } else if p.take("script") {
        p.need("{")?;
        let mut body = Vec::new();
        while !p.take("}") {
            body.push(p.statement()?);
        }
        if !matches!(p.current().token, Token::Eof) {
            return Err(p.fail(tr!(script_unexpected_trailing_content)));
        }
        programs.push((Preset::default(), body));
    } else {
        programs.push((Preset::default(), p.program()?));
    }
    Ok(programs)
}

pub fn preset_names(source: &str) -> Result<Vec<String>, ScriptError> {
    Ok(parse(source)?
        .into_iter()
        .map(|(p, _)| p.name)
        .filter(|v| !v.is_empty())
        .collect())
}

pub(crate) fn read_preset(source: &str, name: Option<&str>) -> Result<Preset, ScriptError> {
    let mut parsed = parse(source)?;
    match name {
        Some(name) => parsed
            .into_iter()
            .find(|(p, _)| p.name == name)
            .map(|(p, _)| p)
            .ok_or_else(|| ScriptError::Execution(tr!(script_preset_not_found, name))),
        None if parsed.len() == 1 => Ok(parsed.remove(0).0),
        None => Err(ScriptError::Execution(
            tr!(script_preset_name_required).into(),
        )),
    }
}

pub fn run_named<E: RgScriptExecutor>(
    source: &str,
    name: Option<&str>,
    executor: &mut E,
) -> Result<Value, ScriptError> {
    run_at(source, name, Path::new("command.rgs"), executor)
}

pub(crate) fn run_at<E: RgScriptExecutor>(
    source: &str,
    name: Option<&str>,
    path: &Path,
    executor: &mut E,
) -> Result<Value, ScriptError> {
    let mut parsed = parse(source).map_err(|error| error.in_file(path))?;
    let (preset, program) = match name {
        Some(name) => parsed
            .into_iter()
            .find(|(p, _)| p.name == name)
            .ok_or_else(|| ScriptError::Execution(tr!(script_preset_not_found, name)))?,
        None if parsed.len() == 1 => parsed.remove(0),
        None => {
            return Err(ScriptError::Execution(
                tr!(script_preset_name_required).into(),
            ))
        }
    };
    executor.configure(&preset)?;
    let mut ev = Evaluator {
        env: Env::new(None),
        frames: vec!["script".into()],
        modules: Modules::new(path),
        exec: executor,
        steps: 0,
        depth: 0,
        pending: None,
        propagating: None,
    };
    ev.run(&program)
        .map(|v| json_value(&v))
        .map_err(|error| error.in_file(path))
}
