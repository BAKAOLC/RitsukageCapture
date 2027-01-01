use super::*;

// Each color has a separate encoded source. Publish all copies before
// announcing any of them so a failed second destination leaves no half-pair.
fn copy_outputs(outputs: &[PathBuf], count_per_color: usize) -> Result<()> {
    if count_per_color == 1 {
        return Ok(());
    }
    let groups = outputs.chunks(count_per_color);
    let mut published: Vec<_> = groups.clone().map(|group| &group[0]).collect();
    for group in groups {
        for target in &group[1..] {
            let copy = || -> io::Result<()> {
                let parent = target.parent().unwrap();
                fs::create_dir_all(parent)?;
                let mut input = fs::File::open(&group[0])?;
                let mut output = tempfile::NamedTempFile::new_in(parent)?;
                io::copy(&mut input, &mut output)?;
                output.persist_noclobber(target).map_err(|e| e.error)?;
                Ok(())
            };
            if let Err(error) = copy() {
                for file in published {
                    let _ = fs::remove_file(file);
                }
                return Err(fail(error));
            }
            published.push(target);
        }
    }
    Ok(())
}

#[test]
fn paired_copies_retain_color_order_and_preserve_existing_files() {
    let folder = tempfile::tempdir().unwrap();
    let primary = folder.path().join("capture.webp");
    let copy = folder.path().join("subdir/capture.webp");
    let outputs = video::paths(&[primary.clone(), copy.clone()], true);
    assert_eq!(outputs[2], folder.path().join("capture.hdr.png"));
    assert_eq!(outputs[3], folder.path().join("subdir/capture.hdr.png"));
    fs::write(&outputs[0], b"sdr").unwrap();
    fs::write(&outputs[2], b"hdr").unwrap();
    copy_outputs(&outputs, 2).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"sdr");
    assert_eq!(fs::read(&outputs[3]).unwrap(), b"hdr");
    assert_eq!(
        available(outputs[2].clone(), false, &[]),
        folder.path().join("capture-1.hdr.png")
    );
    fs::remove_file(&copy).unwrap();
    assert_eq!(
        available(copy.clone(), true, &[]),
        folder.path().join("subdir/capture-1.webp")
    );
    assert!(copy_outputs(&outputs, 2).is_err());
    assert!(outputs[..3].iter().all(|output| !output.exists()));
    assert_eq!(fs::read(&outputs[3]).unwrap(), b"hdr");
}

fn output_path(
    base: &Path,
    raw: &str,
    preset: &Preset,
    stamp: &chrono::DateTime<Local>,
    sequence: usize,
    ext: &str,
    color: ColorMode,
) -> Result<PathBuf> {
    let path = base.join(raw);
    let file = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| fail(tr!(script_output_filename_required)))?;
    let window = if file.contains("{title}") || file.contains("{process}") {
        find_window(preset)?
    } else {
        None
    };
    let clean = |value: &str| value.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let file = video::output_name(file, ext, color)
        .replace(
            "{timestamp}",
            &stamp.format("%Y%m%d-%H%M%S-%3f").to_string(),
        )
        .replace("{date}", &stamp.format("%Y-%m-%d").to_string())
        .replace("{time}", &stamp.format("%H-%M-%S").to_string())
        .replace("{preset}", &clean(&preset.name))
        .replace("{sequence}", &sequence.to_string())
        .replace(
            "{id}",
            &format!(
                "{:x}-{:x}-{sequence}",
                std::process::id(),
                stamp.timestamp_nanos_opt().unwrap_or_default()
            ),
        )
        .replace(
            "{title}",
            &clean(window.as_ref().map_or("", |w| w.title.as_str())),
        )
        .replace(
            "{process}",
            &clean(window.as_ref().map_or("", |w| w.app_name.as_str())),
        );
    Ok(path.with_file_name(file))
}

impl Host<'_> {
    pub(super) fn start_many(&mut self, targets: &Value) -> Result<()> {
        if self.active.is_some() {
            return Err(fail(tr!(script_already_recording)));
        }
        let targets = targets
            .as_array()
            .ok_or_else(|| fail(tr!(script_record_many_outputs_array_required)))?;
        if targets.is_empty() || targets.len() > 8 {
            return Err(fail(tr!(script_recording_output_count)));
        }
        let stamp = Local::now();
        let mut names = BTreeSet::new();
        let mut destinations = BTreeSet::new();
        let mut planned = Vec::new();
        for (index, item) in targets.iter().enumerate() {
            let name = string(item, "name")?.to_owned();
            let file = item["presetFile"].as_str();
            let preset_name = item["presetName"].as_str();
            let overrides = &item["options"];
            let explicit = item
                .get("target")
                .or_else(|| overrides.get("target"))
                .or_else(|| overrides["videoSettings"].get("target"));
            let inherited = file.is_none() && preset_name.is_none() && explicit.is_none();
            let (preset, root, scene) = if explicit.is_some() {
                if file.is_some() || preset_name.is_some() {
                    return Err(fail(tr!(script_output_target_preset_conflict)));
                }
                (Preset::default(), self.base.clone(), Scene::default())
            } else if inherited {
                (self.preset.clone(), self.base.clone(), self.scene.fork())
            } else {
                let (preset, root) = if let Some(file) = file {
                    let preset_path = self.base.join(file);
                    let data = fs::read_to_string(&preset_path).map_err(fail)?;
                    (
                        crate::rgscript::read_preset(&data, preset_name)?,
                        preset_path.parent().unwrap_or(&self.base).to_owned(),
                    )
                } else {
                    (
                        crate::rgscript::read_preset(self.source, preset_name)?,
                        self.base.clone(),
                    )
                };
                let scene = Scene::new(&preset);
                (preset, root, scene)
            };
            if desktop::portal_session()
                && preset.layout.as_ref().is_none_or(|l| {
                    l.layers
                        .iter()
                        .any(|region| region.file.is_none() && region.channel.is_none())
                })
            {
                return Err(fail(tr!(script_system_picker_source_restriction)));
            }
            let mut settings = video::settings(&preset, overrides)?;
            let raw = string(item, "path")?;
            let hdr = video::hdr_destination(raw, &mut settings)?;
            let ext = settings["format"]
                .as_str()
                .or_else(|| {
                    Path::new(raw)
                        .extension()
                        .and_then(|s| s.to_str())
                        .filter(|s| {
                            matches!(
                                s.to_lowercase().as_str(),
                                "webp" | "apng" | "mp4" | "webm" | "gif"
                            )
                        })
                })
                .unwrap_or(if hdr { "apng" } else { "gif" })
                .to_lowercase();
            video::animation_settings(&mut settings, &ext, preset.layout.is_some())?;
            let mut options = Self::options(&settings, &ext)?;
            let path = output_path(
                &self.base,
                raw,
                &preset,
                &stamp,
                index + 1,
                &ext,
                options.color,
            )?;
            if !names.insert(name.clone()) {
                return Err(fail(tr!(script_duplicate_recording_output)));
            }
            if let Some(target) = explicit {
                options.target = serde_json::from_value(target.clone()).map_err(fail)?;
            } else if preset.layout.is_none() {
                options.target = region(&preset, find_window(&preset)?.as_ref())?;
            }
            options.path = path.clone();
            video::resolve_audio(&mut options, &settings, &self.base)?;
            let mapped = video::resolve_color(&mut options, preset.layout.is_some(), &settings)?;
            let outputs = video::paths(
                std::slice::from_ref(&path),
                options.color == ColorMode::Both,
            );
            video::reserve_paths(&mut destinations, &outputs, false)?;
            let copy = settings["copy"].as_bool().unwrap_or(false);
            planned.push((
                name,
                path,
                options,
                scene,
                preset.layout,
                root,
                inherited,
                copy,
                mapped,
            ));
        }
        self.outputs.clear();
        self.results.clear();
        self.capture_sources.clear();
        let mut jobs = Vec::new();
        let group = StartGroup::default();
        for (name, path, opts, scene, layout, root, inherited, copy, mapped) in planned {
            self.capture_sources.insert(
                name.clone(),
                media::CaptureSource::new(&opts, layout.clone(), root.clone(), scene.clone()),
            );
            let paired = opts.color == ColorMode::Both;
            let job = if let Some(layout) = layout {
                scene.prepare(&group, opts, layout, root)
            } else {
                video::prepare(&group, opts, mapped)
            };
            jobs.push(Track {
                name,
                paths: vec![path],
                paired,
                job,
                scene,
                copy,
                inherited,
                staging: None,
            });
        }
        let started = group.start(|| self.control.check())?;
        self.active = Some(Active {
            jobs,
            started,
            paused: None,
            multiple: true,
        });
        (self.notify)(Event::Recording(true));
        Ok(())
    }
    pub(super) fn streams(&self) -> Value {
        let Some(group) = &self.active else {
            return Value::Array(self.results.clone());
        };
        let mut streams = self.results.clone();
        streams.extend(group.jobs.iter().map(|track|{
            let progress=track.job.progress();
            let state=if track.job.done() || progress.finalizing {"encoding"} else if progress.paused {"paused"} else {"recording"};
            json!({"name":track.name,"path":track.paths[0],"outputs":video::paths(&track.paths,track.paired),"state":state,"captured":progress.captured,
                "encoded":progress.frames,"elapsed":progress.duration_ms as f64/1000.,"error":null})
        }));
        Value::Array(streams)
    }
    pub(super) fn scene_action(&self, name: &str, args: &[Value]) -> Result<Value> {
        if let Some(action) = name.strip_suffix("For") {
            let output = args
                .first()
                .and_then(Value::as_str)
                .ok_or_else(|| fail(tr!(an_output_name_is_required)))?;
            let track = self
                .active
                .as_ref()
                .and_then(|a| a.jobs.iter().find(|t| t.name == output))
                .ok_or_else(|| fail(tr!(script_recording_output_not_found, output)))?;
            return track.scene.update(action, &args[1..]);
        }
        let result = self.scene.update(name, args)?;
        if let Some(group) = &self.active {
            for track in group.jobs.iter().filter(|t| t.inherited) {
                track.scene.update(name, args)?;
            }
        }
        Ok(result)
    }
    pub(super) fn set_paused(&mut self, pause: bool) -> Result<()> {
        let session = self
            .active
            .as_mut()
            .ok_or_else(|| fail(tr!(no_recording_is_active)))?;
        if pause == session.paused.is_some() {
            return Ok(());
        }
        if pause && session.jobs.iter().any(|track| !track.job.can_pause()) {
            return Err(fail(tr!(script_external_audio_pause_unsupported)));
        }
        if pause {
            session.paused = Some(Instant::now());
        } else if let Some(at) = session.paused.take() {
            session.started += at.elapsed();
        }
        for track in &session.jobs {
            track.job.send(if pause {
                Command::Pause
            } else {
                Command::Resume
            });
        }
        Ok(())
    }

    pub(super) fn control_track(&mut self, operation: &str, name: &str) -> Result<()> {
        let session = self
            .active
            .as_mut()
            .ok_or_else(|| fail(tr!(no_recording_is_active)))?;
        let index = session
            .jobs
            .iter()
            .position(|t| t.name == name)
            .ok_or_else(|| fail(tr!(script_named_recording_output_not_found, name)))?;
        let cmd = match operation {
            "pause" => Command::Pause,
            "resume" => Command::Resume,
            "stop" => Command::Stop,
            "cancel" => Command::Cancel,
            _ => return Err(fail(tr!(script_unsupported_recording_operation))),
        };
        if cmd == Command::Pause && !session.jobs[index].job.can_pause() {
            return Err(fail(tr!(script_external_audio_pause_unsupported)));
        }
        session.jobs[index].job.send(cmd);
        if matches!(cmd, Command::Stop | Command::Cancel) {
            let track = session.jobs.remove(index);
            if session.jobs.is_empty() {
                self.active = None;
                (self.notify)(Event::Recording(false));
            }
            if let Some(paths) = self.join_track(track, cmd == Command::Stop)? {
                self.copy_files(&paths)?;
            }
        }
        Ok(())
    }

    fn join_track(&mut self, track: Track, save: bool) -> Result<Option<Vec<PathBuf>>> {
        let progress = track.job.progress();
        let result = track.job.wait();
        let path = &track.paths[0];
        if !save {
            self.results.push(
                json!({"name":track.name,"path":path,"state":"cancelled","captured":progress.captured,
                "encoded":0,"elapsed":progress.duration_ms as f64/1000.,"error":null}),
            );
            return Ok(None);
        }
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                self.results.push(json!({"name":track.name,"path":path,"state":"failed","captured":progress.captured,
                    "encoded":0,"elapsed":progress.duration_ms as f64/1000.,"error":error.to_string()}));
                return Err(fail(error));
            }
        };
        let outputs = video::paths(&track.paths, report.paired);
        if let Some(staging) = track.staging {
            video::publish(staging, &outputs)?;
        }
        copy_outputs(&outputs, track.paths.len())?;
        for p in &outputs {
            self.outputs.push(p.clone());
            (self.notify)(Event::Saved(p.clone()));
        }
        (self.notify)(Event::Print(tr!(
            script_recording_summary,
            report.frames,
            report.duration_ms,
            report.missed
        )));
        self.results.push(json!({"name":track.name,"path":path,"outputs":outputs,"state":"complete","error":null,
            "captured":report.captured,"encoded":report.frames,"elapsed":report.duration_ms as f64/1000.,"bytes":report.disk_bytes}));
        Ok(track.copy.then_some(outputs))
    }

    pub(super) fn finish(&mut self, save: bool) -> Result<()> {
        let Some(active) = self.active.take() else {
            return Ok(());
        };
        for track in &active.jobs {
            track
                .job
                .send(if save { Command::Stop } else { Command::Cancel });
        }
        let mut copies = Vec::new();
        let mut failed = None;
        for track in active.jobs {
            match self.join_track(track, save) {
                Ok(Some(paths)) => copies.extend(paths),
                Ok(None) => {}
                Err(error) => {
                    if active.multiple {
                        (self.notify)(Event::Print(error.to_string()));
                    }
                    failed = Some(error)
                }
            }
        }
        (self.notify)(Event::Recording(false));
        if let Some(error) = failed {
            if !active.multiple || self.outputs.is_empty() {
                return Err(error);
            }
        }
        if !copies.is_empty() {
            self.copy_files(&copies)?;
        }
        Ok(())
    }
}
