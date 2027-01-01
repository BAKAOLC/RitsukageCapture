//! Keep UI ownership with the resident process. Script workers use the same
//! local command protocol as the CLI, including operation-scoped cancellation.
use super::*;
use ritsukage_ipc_core::local;
use std::{
    sync::mpsc,
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

fn invalid() -> ScriptError {
    fail(tr!(invalid_action_arguments))
}

fn describe(v: &Value) -> Value {
    json!({"id":v["Id"], "kind":v["Kind"], "name":v["Name"],
           "enabled":v["Enabled"], "fileParameter":v["FileParameter"]})
}

fn request(route: &[String], args: &[String]) -> io::Result<Value> {
    let client = local::connect(&ritsukage_settings_core::data_directory())?;
    if route.is_empty() {
        client.call(args)
    } else {
        client.call(&[route, args].concat())
    }
}

fn failure(message: &Value) -> Value {
    json!({"ok":false, "error":message})
}

fn command(args: &[Value]) -> Result<Vec<String>> {
    let Some((kind, options)) = args.split_first() else {
        return Err(invalid());
    };
    let kind = kind
        .as_str()
        .filter(|k| *k != "RunScript")
        .ok_or_else(invalid)?;
    let mut cmd = vec![
        "actions".into(),
        "run".into(),
        "kind".into(),
        kind.to_owned(),
    ];
    let fields = match options {
        [] | [Value::Null] => return Ok(cmd),
        [Value::Object(values)] => values,
        _ => return Err(invalid()),
    };
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("parameter" | "preset", Value::String(value)) => {
                cmd.extend([format!("--{key}"), value.clone()])
            }
            ("arguments", Value::Object(pairs)) => {
                for (name, value) in pairs {
                    if name.trim().is_empty() || name.contains('=') {
                        return Err(invalid());
                    }
                    let text = match value {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => return Err(invalid()),
                    };
                    cmd.extend(["--arg".into(), format!("{name}={text}")]);
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(cmd)
}

fn run(mut command: Vec<String>, route: Vec<String>, control: &Control) -> Result<Value> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let id = format!("rgscript-{}-{}", std::process::id(), now.as_nanos());
    command.extend(["--id".into(), id.clone()]);
    let (tx, rx) = mpsc::channel();
    let worker_route = route.clone();
    thread::Builder::new()
        .name("action-reply".into())
        .spawn(move || {
            let _ = tx.send(request(&worker_route, &command));
        })
        .map_err(fail)?;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(data) => return data.map_err(fail),
            Err(mpsc::RecvTimeoutError::Timeout) if control.cancelled() => {
                let _ = request(&route, &["script".into(), "cancel".into(), id]);
                return Err(fail(tr!(script_canceled)));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => return Err(fail(e)),
        }
    }
}

pub(super) fn call(action: &str, args: &[Value], control: &Control) -> Result<Value> {
    control.check()?;
    let route = control.action_route().map_err(fail)?;
    let (kind, command) = match (action, args) {
        ("actions.list", []) => {
            let reply = request(&route, &["actions".into(), "list".into()]).map_err(fail)?;
            let actions = reply["Actions"]
                .as_array()
                .ok_or_else(|| fail(&reply["Message"]))?;
            return Ok(Value::Array(actions.iter().map(describe).collect()));
        }
        ("actions.get" | "actions.runId", [Value::String(id)]) => {
            let reply =
                request(&route, &["actions".into(), "get".into(), id.clone()]).map_err(fail)?;
            if reply["Success"] != true {
                return Ok(failure(&reply["Message"]));
            }
            let item = &reply["Actions"][0];
            if action == "actions.get" {
                return Ok(json!({"ok":true, "value":describe(item)}));
            }
            let kind = item["Kind"].as_str().ok_or_else(invalid)?.to_owned();
            (
                kind,
                vec!["actions".into(), "run".into(), "id".into(), id.clone()],
            )
        }
        ("actions.run", _) => {
            let cmd = command(args)?;
            (cmd[3].clone(), cmd)
        }
        ("actions.pinFiles", [Value::Array(paths)]) => {
            let mut cmd = vec!["pin-files".to_owned()];
            for path in paths {
                cmd.push(path.as_str().ok_or_else(invalid)?.to_owned());
            }
            let reply = request(&route, &cmd).map_err(fail)?;
            return Ok(if reply["Success"] == true {
                json!({"ok":true, "value":null})
            } else {
                failure(&reply["Message"])
            });
        }
        _ => return Err(invalid()),
    };
    let mut reply = run(command, route, control)?;
    if reply["Success"] != true {
        return Ok(failure(&reply["Message"]));
    }
    let mut paths = json!([]);
    let mut region = Value::Null;
    if kind.starts_with("Screenshot")
        || matches!(kind.as_str(), "CaptureActiveWindow" | "CaptureLastRegion")
    {
        if reply["Outputs"].is_array() {
            paths = reply["Outputs"].take();
        }
        if let Some([x, y, w, h]) = reply["Region"].as_array().map(Vec::as_slice) {
            region = json!({"x":x,"y":y,"width":w,"height":h});
        }
    }
    Ok(json!({"ok":true,"value":{"paths":paths,"region":region}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arguments_preserve_types_and_use_one_cli_value_per_field() {
        let cmd = command(&[
            json!("RunPreset"),
            json!({"parameter":"a b.rgpreset", "arguments":{"x":-34,"label":"a=b","record":true}}),
        ])
        .unwrap();
        assert!(cmd.contains(&"a b.rgpreset".into()));
        assert!(cmd.contains(&"x=-34".into()));
        assert!(cmd.contains(&"label=a=b".into()));
        assert!(cmd.contains(&"record=true".into()));
        assert!(command(&[json!("RunScript")]).is_err());
    }
}
