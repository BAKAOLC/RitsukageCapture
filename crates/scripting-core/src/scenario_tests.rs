use super::*;

fn execute(root: &Path, source: &str, preset: Option<&str>) -> Result<Value> {
    ScriptRun {
        source,
        path: &root.join("run.rgpreset"),
        preset,
        args: &[],
        control: Control::default(),
        breakpoints: BTreeSet::new(),
    }
    .execute_independent(|_| {})
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("assets")).unwrap();
    fs::write(
        dir.path().join("assets/moving-dot.gif"),
        include_bytes!("../../../examples/assets/moving-dot.gif"),
    )
    .unwrap();
    dir
}

#[test]
fn file_animation_has_independent_effects_and_contact_sheet() {
    let dir = setup();
    let source = include_str!("../../../examples/file-animation.rgpreset")
        .replace("../captures", "./output")
        .replace("wait(2);", "wait(0.2);");
    let result = execute(dir.path(), &source, None).unwrap();
    assert_eq!(result["ok"], true);
    let outputs: Vec<_> = fs::read_dir(dir.path().join("output/media"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(outputs.len(), 2);
    let gif = outputs
        .iter()
        .map(|item| item.path())
        .find(|p| p.extension().unwrap() == "gif")
        .unwrap();
    assert_eq!(image::image_dimensions(gif).unwrap(), (320, 120));
}

#[test]
fn eight_sources_use_separate_layouts_and_controls() {
    let dir = setup();
    let mut specs = Vec::new();
    for i in 0..8 {
        specs.push(format!(r#"{{name:'out{i}',path:'output/{{timestamp}}-{{sequence}}.gif',options:{{fps:10,copy:false}}}}"#));
    }
    let script = format!(
        r#"preset "八路" {{
        layout(24,16) {{
            region "layer" {{ source file './assets/moving-dot.gif'; place(0,0,24,16); }}
        }}
        script {{
            record.startMany([{}]);
            scene.opacityFor('out3','layer',0.5);
            assert(scene.getFor('out3','layer').opacity == 0.5);
            assert(scene.getFor('out4','layer').opacity == 1);
            record.pauseFor('out2');
            wait(0.12);
            record.resumeFor('out2');
            record.cancelFor('out6');
            wait(0.12);
            record.stopFor('out7');
            record.stop();
            return record.outputs();
        }}
    }}"#,
        specs.join(",")
    );
    let output = execute(dir.path(), &script, None).unwrap();
    let streams = output.as_array().unwrap();
    assert_eq!(streams.len(), 8);
    assert_eq!(
        streams.iter().filter(|s| s["state"] == "cancelled").count(),
        1
    );
    assert_eq!(
        streams.iter().filter(|s| s["state"] == "complete").count(),
        7
    );
    let mut prefixes = BTreeSet::new();
    for stream in streams.iter().filter(|s| s["state"] == "complete") {
        let path = Path::new(stream["path"].as_str().unwrap());
        assert_eq!(image::image_dimensions(path).unwrap(), (24, 16));
        prefixes.insert(
            path.file_stem()
                .unwrap()
                .to_string_lossy()
                .rsplit_once('-')
                .unwrap()
                .0
                .to_owned(),
        );
    }
    assert_eq!(prefixes.len(), 1);
}

#[test]
fn named_preset_is_read_without_executing_its_own_script() {
    let dir = setup();
    let source = r#"preset "source" {
        layout(12,8) { region "asset" {source file './assets/moving-dot.gif';place(0,0,12,8);} }
        record {format APng; scale 1;}
        script {throw "不应执行";}
    }
    preset "main" {script {
        record.startMany([{name:"child",presetName:"source",path:"view"}]);
        const snapshots = capture.saveOutputs([
            {path:"still.png",color:OutputColorMode.Sdr},
            {path:"still.jpg",quality:90}
        ], {outputName:"child",scalePercent:50})?;
        assert(snapshots.length == 2);
        wait(0.08); record.stop();
        return result.ok(null);
    }}"#;
    execute(dir.path(), source, Some("main")).unwrap();
    assert_eq!(
        image::image_dimensions(dir.path().join("view.apng")).unwrap(),
        (12, 8)
    );
    for name in ["still.png", "still.jpg"] {
        assert_eq!(
            image::image_dimensions(dir.path().join(name)).unwrap(),
            (6, 4)
        );
    }
}

#[cfg(windows)]
#[test]
fn hdr_layout_records_and_captures_both_colors_from_one_scene() -> anyhow::Result<()> {
    use half::f16;
    let dir = tempfile::tempdir()?;
    let rgb = f16::from_f32(8.).to_le_bytes().repeat(3 * 3 * 3);
    let image = desktop::HdrImage::new(3, 3, rgb, 80.);
    ritsukage_recording::write_hdr_png(
        &image,
        None,
        fs::File::create(dir.path().join("high.png"))?,
    )?;
    execute(
        dir.path(),
        r#"preset "hdr" {
        layout(3,3){ region "light"{ source file "high.png"; } }
        record { color Both; format WebP; scale 1; fps 20; copy false; }
        save to "." as "render.{ext}";
        script {
            capture.saveOutputs([{path:"scene.png"},{path:"scene.hdr.png",color:OutputColorMode.Hdr}],{scalePercent:100})?;
            start();wait(0.08);stop();
            assert(status().outputs.length==2);
            return result.ok(null);
        }
    }"#,
        None,
    )?;
    for file in ["scene.png", "render.webp"] {
        assert_eq!(image::image_dimensions(dir.path().join(file))?, (3, 3));
    }
    let recovered =
        ritsukage_image_codecs::open_hdr_png(&dir.path().join("scene.hdr.png"))?.unwrap();
    assert!((f16::from_le_bytes([recovered.rgb[0], recovered.rgb[1]]).to_f32() - 8.).abs() < 0.02);
    let mut animation = ritsukage_review::Reader::open(&dir.path().join("render.hdr.png"))?;
    let mut pixels = Vec::new();
    assert!(animation.read_hdr_at(0, &mut pixels)?);
    assert_eq!(pixels.len(), 3 * 3 * 4);
    assert!((f16::from_bits(pixels[0]).to_f32() - 8.).abs() < 0.04);
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[test]
fn video_handles_preserve_old_files_on_cancel_and_reject_sdr_only_hdr_sources() {
    let dir = setup();
    fs::write(
        dir.path().join("short.wav"),
        include_bytes!("../../../assets/screenshot.wav"),
    )
    .unwrap();
    fs::write(dir.path().join("previous.webm"), b"original").unwrap();
    let source = r#"preset "video" {
        layout(32,24) { region "layer" { source file "./assets/moving-dot.gif";place(0,0,32,24); } }
        record { fps 20; color Sdr; toneMap HighlightCompression; }
        script {
            const videoSettings:VideoOptions={format:VideoFormat.WebM,divisor:1,
                color:OutputColorMode.Sdr,toneMap:HdrToneMapMode.ReferenceWhite,
                audioInputs:[{input:"short.wav"},{input:"./short.wav",format:"wav"}],
                separateAudioTracks:true,overwrite:true,microphone:false,systemAudio:false};
            const first:VideoHandle=video.start("previous.webm",videoSettings)?;
            assert(video.stop("invalid").isErr);
            const stopped=video.stop(first.id,true)?;
            assert(stopped.cancelled);
            const next=video.start("new.webm",videoSettings)?;
            assert(next.outputs.length==1);
            wait(0.08);
            const completed=video.stop(next.id)?;
            assert(!completed.cancelled);
            const done=video.wait(next.id)?;
            assert(done.path==next.path);
            assert(video.start("bad.mp4",{color:OutputColorMode.Hdr}).isErr);
            assert(capture.saveOutputs([{path:"a.png"},{path:"b.exr",color:OutputColorMode.Hdr}]).isErr);
            return result.ok(null);
        }
    }"#;
    execute(dir.path(), source, None).unwrap();
    assert_eq!(
        fs::read(dir.path().join("previous.webm")).unwrap(),
        b"original"
    );
    let encoded = fs::read(dir.path().join("new.webm")).unwrap();
    assert_eq!(
        encoded.windows(8).filter(|id| *id == b"OpusHead").count(),
        2
    );
    assert!(!dir.path().join("bad.mp4").exists());
    assert!(!dir.path().join("a.png").exists());
}

#[test]
fn existing_destination_rejects_the_entire_group() {
    let dir = setup();
    fs::write(dir.path().join("existing.gif"), b"existing").unwrap();
    let script = r#"preset "test" {
      layout(12,8){region "asset" {source file './assets/moving-dot.gif';place(0,0,12,8);}}
      script {record.startMany([{name:"a",path:"new.gif"},{name:"b",path:"existing.gif"}]);}
    }"#;
    assert!(execute(dir.path(), script, None).is_err());
    assert!(!dir.path().join("new.gif").exists());
    assert_eq!(
        fs::read(dir.path().join("existing.gif")).unwrap(),
        b"existing"
    );
}

#[test]
fn json_group_resolves_each_sources_assets_and_stops_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    for (name, color) in [("red", [255, 0, 0, 255]), ("blue", [0, 0, 255, 255])] {
        let folder = dir.path().join(name);
        fs::create_dir(&folder).unwrap();
        image::RgbaImage::from_pixel(1, 1, image::Rgba(color))
            .save(folder.join("source.png"))
            .unwrap();
        fs::write(
            folder.join("view.rgpreset"),
            r#"preset "view" {
                layout(32,20) { region "asset" {source file "./source.png";} }
                record { format APng; scale 1; }
                script { throw "source presets must not execute"; }
            }"#,
        )
        .unwrap();
    }
    let source = json!({"version":1, "commands":[
        {"action":"record.startMany", "parameters":{"outputs":[
            {"name":"first", "path":"red.gif", "presetFile":"red/view.rgpreset",
             "options":{"format":"Gif", "fps":10, "scale":2}},
            {"name":"second", "path":"blue.apng", "presetFile":"blue/view.rgpreset"}
        ]}},
        {"action":"wait", "parameters":{"duration_ms":120}},
        {"action":"record.stopFor", "parameters":{"name":"first"}},
        {"action":"record.outputs"},
        {"action":"record.stop"}
    ]})
    .to_string();
    let mut statuses = Value::Null;
    ScriptRun {
        path: &dir.path().join("run.json"),
        source: &source,
        args: &[],
        preset: None,
        control: Control::default(),
        breakpoints: BTreeSet::new(),
    }
    .execute_independent(|event| {
        if let Event::Print(text) = event {
            if let Ok(Value::Array(items)) = serde_json::from_str(&text) {
                statuses = Value::Array(items);
            }
        }
    })
    .unwrap();
    assert_eq!(statuses[0]["name"], "first");
    assert_eq!(statuses[0]["state"], "complete");
    assert_eq!(statuses[1]["name"], "second");
    assert_eq!(statuses[1]["state"], "recording");
    let red = image::open(dir.path().join("red.gif")).unwrap().to_rgba8();
    let blue = image::open(dir.path().join("blue.apng"))
        .unwrap()
        .to_rgba8();
    assert_eq!(red.dimensions(), (16, 10));
    assert_eq!(blue.dimensions(), (32, 20));
    assert!(red[(0, 0)][0] > red[(0, 0)][2]);
    assert!(blue[(0, 0)][2] > blue[(0, 0)][0]);
}

#[test]
fn a_broken_source_does_not_discard_successful_peers() {
    let dir = setup();
    let source = r#"preset "missing" {
        layout(12,8) { region "asset" {source file "./missing.gif";} }
        script {}
    }
    preset "main" {
        layout(12,8) { region "asset" {source file "./assets/moving-dot.gif";} }
        script {
            record.startMany([{name:"good",path:"good.gif"},
                              {name:"bad",path:"bad.gif",presetName:"missing"}]);
            wait(0.08);
            record.stop();
            return record.outputs();
        }
    }"#;
    let streams = execute(dir.path(), source, Some("main")).unwrap();
    assert_eq!(streams[0]["state"], "complete");
    assert_eq!(streams[1]["state"], "failed");
    assert!(streams[1]["error"].is_string());
    assert!(dir.path().join("good.gif").is_file());
    assert!(!dir.path().join("bad.gif").exists());
}

#[test]
fn window_and_multi_source_examples_parse_without_devices() {
    for source in [
        include_str!("../../../examples/luastg-dynamic-layout.rgpreset"),
        include_str!("../../../examples/luastg-world.rgpreset"),
        include_str!("../../../examples/luastg-screen-context.rgpreset"),
        include_str!("../../../examples/multi-recording.rgpreset"),
        include_str!("../../../examples/sources/luastg-camera.rgpreset"),
        include_str!("../../../examples/sources/luastg-screen.rgpreset"),
    ] {
        assert_eq!(
            check_source(source, Path::new("example.rgpreset"))
                .unwrap()
                .len(),
            1
        );
    }
}
