use super::*;

#[derive(Debug, Clone)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub background: String,
    pub layers: Vec<Layer>,
    pub(crate) fallback_sources: Vec<Option<usize>>,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub name: String,
    pub file: Option<FileSource>,
    pub channel: Option<ChannelSource>,
    pub process: Option<String>,
    pub title: Option<String>,
    pub window: bool,
    pub follow: bool,
    pub area: Option<Area>,
    pub place: [i32; 4],
    pub shape: Shape,
    pub missing: Missing,
}

#[derive(Debug, Clone)]
pub struct FileSource {
    pub path: String,
    pub ffmpeg: bool,
    pub live: bool,
    pub size: Option<(u32, u32)>,
    pub stale_after: f64,
    pub position: f64,
    pub speed: f64,
    pub looping: bool,
    pub hold_last: bool,
}

impl FileSource {
    pub fn max_speed(&self) -> f64 {
        if self.ffmpeg {
            16.
        } else {
            100.
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChannelSource {
    pub name: String,
    pub delay: f64,
    pub stale_after: f64,
    pub hold_last: bool,
}

#[derive(Debug, Clone, Default)]
pub enum Shape {
    #[default]
    Rectangle,
    Rounded(u32),
    Ellipse,
    Polygon(Vec<(i32, i32)>),
}

#[derive(Debug, Clone, Default)]
pub enum Missing {
    #[default]
    Unspecified,
    Stop,
    Transparent,
    Color(String),
    Image(String),
    Source(String),
}

#[derive(Debug, Clone)]
pub struct Area {
    pub kind: String,
    coords: [(Expr, bool); 4],
    constants: HashMap<String, f64>,
}

fn measure(
    expr: &Expr,
    constants: &HashMap<String, f64>,
    w: u32,
    h: u32,
) -> Result<f64, ScriptError> {
    let eval = |expr| measure(expr, constants, w, h);
    let error = || ScriptError::Execution(tr!(script_invalid_selection_expression).into());
    let result = match expr {
        Expr::Number(n) => *n,
        Expr::Name(name) if name == "width" => w as f64,
        Expr::Name(name) if name == "height" => h as f64,
        Expr::Name(name) => *constants
            .get(name)
            .ok_or_else(|| ScriptError::Execution(tr!(script_unknown_selection_variable, name)))?,
        Expr::Unary(op, v) if op == "-" => -eval(v)?,
        Expr::Binary(op, l, r) => {
            let a = eval(l)?;
            let b = eval(r)?;
            match op.as_str() {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "%" => a % b,
                _ => return Err(error()),
            }
        }
        Expr::Call(function, args, _) => {
            let name = match &**function {
                Expr::Name(n) | Expr::Member(_, n, _) => n.as_str(),
                _ => return Err(error()),
            };
            let first = eval(args.first().ok_or_else(error)?)?;
            match name {
                "round" => first.round(),
                "floor" => first.floor(),
                "ceil" => first.ceil(),
                "abs" => first.abs(),
                "min" | "max" => {
                    args[1..]
                        .iter()
                        .try_fold(first, |value, expr| -> Result<f64, ScriptError> {
                            let other = eval(expr)?;
                            Ok(if name == "min" {
                                value.min(other)
                            } else {
                                value.max(other)
                            })
                        })?
                }
                _ => return Err(error()),
            }
        }
        _ => return Err(error()),
    };
    if !result.is_finite() {
        return Err(error());
    }
    Ok(result)
}

impl Area {
    pub fn resolve(&self, width: u32, height: u32) -> Result<[i32; 4], ScriptError> {
        let mut values = [0; 4];
        for (index, (expr, percent)) in self.coords.iter().enumerate() {
            let base = if index % 2 == 0 { width } else { height };
            let value = measure(expr, &self.constants, width, height)?;
            let value = if *percent {
                value * base as f64 / 100.0
            } else {
                value
            };
            let px = value.round();
            if !(i32::MIN as f64..=i32::MAX as f64).contains(&px) || (index >= 2 && px < 1.) {
                return Err(ScriptError::Execution(
                    tr!(script_invalid_selection_bounds).into(),
                ));
            }
            values[index] = px as i32;
        }
        Ok(values)
    }
}

impl Parser {
    fn source_flag(&mut self, key: &str) -> Result<bool, ScriptError> {
        if self.take("true") || self.take("on") {
            Ok(true)
        } else if self.take("false") || self.take("off") {
            Ok(false)
        } else {
            Err(self.fail(&tr!(script_boolean_required, key)))
        }
    }

    fn source_expiry(&mut self) -> Result<f64, ScriptError> {
        let seconds = measure(&self.expression(1)?, &self.constants, 0, 0)?;
        if seconds <= 0. {
            return Err(self.fail(tr!(script_positive_frame_expiration_required)));
        }
        Ok(seconds)
    }

    fn source_dimension(&mut self) -> Result<u32, ScriptError> {
        let value = measure(&self.expression(1)?, &self.constants, 0, 0)?;
        if !(1.0..=16384.0).contains(&value) || value.fract() != 0. {
            return Err(self.fail(tr!(script_decoded_dimension_range)));
        }
        Ok(value as u32)
    }

    fn file_source(&mut self, ffmpeg: bool) -> Result<FileSource, ScriptError> {
        let path = self.literal_string()?;
        if path.trim().is_empty() {
            return Err(self.fail(tr!(script_media_path_required)));
        }
        let mut file = FileSource {
            path,
            ffmpeg,
            live: false,
            size: None,
            stale_after: 5.,
            position: 0.,
            speed: 1.,
            looping: true,
            hold_last: true,
        };
        if !self.take("{") {
            return Ok(file);
        }
        let mut seen = HashSet::new();
        while !self.take("}") {
            let key = self.ident()?;
            if !seen.insert(key.clone()) {
                return Err(self.fail(&tr!(script_duplicate_playback_option, key)));
            }
            match key.as_str() {
                "loop" => file.looping = self.source_flag(&key)?,
                "holdLast" => file.hold_last = self.source_flag(&key)?,
                "live" if ffmpeg => file.live = self.source_flag(&key)?,
                "staleAfter" if ffmpeg => file.stale_after = self.source_expiry()?,
                "size" if ffmpeg => {
                    self.need("(")?;
                    let width = self.source_dimension()?;
                    self.need(",")?;
                    let height = self.source_dimension()?;
                    self.need(")")?;
                    file.size = Some((width, height));
                }
                "position" => {
                    file.position = measure(&self.expression(1)?, &self.constants, 0, 0)?;
                    if file.position < 0. {
                        return Err(self.fail(tr!(script_negative_playback_position)));
                    }
                }
                "speed" => {
                    file.speed = measure(&self.expression(1)?, &self.constants, 0, 0)?;
                    let max = file.max_speed();
                    if !(0.0..=max).contains(&file.speed) {
                        return Err(self.fail(&tr!(script_playback_speed_range, max)));
                    }
                }
                _ => return Err(self.fail(&tr!(script_unknown_playback_option, key))),
            }
            self.need(";")?;
        }
        if file.live && file.position != 0. {
            return Err(self.fail(tr!(script_live_source_cannot_seek)));
        }
        Ok(file)
    }

    fn channel_source(&mut self) -> Result<ChannelSource, ScriptError> {
        let name = self.literal_string()?;
        if !crate::channels::valid_name(&name) {
            return Err(self.fail(tr!(invalid_input_channel_name)));
        }
        let mut channel = ChannelSource {
            name,
            delay: 0.1,
            stale_after: 5.,
            hold_last: false,
        };
        if !self.take("{") {
            return Ok(channel);
        }
        let mut seen = HashSet::new();
        while !self.take("}") {
            let key = self.ident()?;
            if !seen.insert(key.clone()) {
                return Err(self.fail(&tr!(script_duplicate_channel_option, key)));
            }
            match key.as_str() {
                "delay" => {
                    channel.delay = measure(&self.expression(1)?, &self.constants, 0, 0)?;
                    if !(0.0..=5.0).contains(&channel.delay) {
                        return Err(self.fail(tr!(script_channel_delay_range)));
                    }
                }
                "staleAfter" => channel.stale_after = self.source_expiry()?,
                "holdLast" => channel.hold_last = self.source_flag(&key)?,
                _ => return Err(self.fail(&tr!(script_unknown_channel_option, key))),
            }
            self.need(";")?;
        }
        Ok(channel)
    }

    pub(super) fn area(&mut self) -> Result<Area, ScriptError> {
        let kind = self.ident()?;
        if !matches!(kind.as_str(), "screen" | "window" | "client") {
            return Err(self.fail(tr!(script_expected_coordinate_space)));
        }
        self.need("(")?;
        let mut coords = std::array::from_fn(|_| (Expr::Null, false));
        for (i, coord) in coords.iter_mut().enumerate() {
            if i != 0 {
                self.need(",")?;
            }
            let expr = self.expression(1)?;
            let percent = self.take("%");
            if percent && kind == "screen" {
                return Err(self.fail(tr!(script_screen_percentages_unsupported)));
            }
            *coord = (expr, percent);
        }
        self.need(")")?;
        self.need(";")?;
        Ok(Area {
            kind,
            coords,
            constants: self.constants.clone(),
        })
    }

    fn tuple(&mut self) -> Result<Vec<i32>, ScriptError> {
        self.need("(")?;
        let mut values = Vec::new();
        loop {
            let expr = self.expression(1)?;
            let value = measure(&expr, &self.constants, 0, 0)?.round();
            values.push(value as i32);
            if self.take(")") {
                break;
            }
            self.need(",")?;
        }
        Ok(values)
    }

    fn shape(&mut self) -> Result<Shape, ScriptError> {
        let result = match self.ident()?.as_str() {
            "rectangle" | "rect" => Shape::Rectangle,
            "ellipse" => Shape::Ellipse,
            "rounded" => {
                let args = self.tuple()?;
                if args.len() != 1 || args[0] < 0 {
                    return Err(self.fail(tr!(specify_a_corner_radius)));
                }
                Shape::Rounded(args[0] as u32)
            }
            "polygon" => {
                let args = self.tuple()?;
                if args.len() < 6 || !args.len().is_multiple_of(2) {
                    return Err(self.fail(tr!(script_polygon_vertex_minimum)));
                }
                Shape::Polygon(args.chunks_exact(2).map(|xy| (xy[0], xy[1])).collect())
            }
            _ => return Err(self.fail(tr!(unknown_layer_shape))),
        };
        self.need(";")?;
        Ok(result)
    }

    pub(super) fn missing(&mut self) -> Result<Missing, ScriptError> {
        let value = match self.ident()?.as_str() {
            "transparent" => Missing::Transparent,
            "color" => Missing::Color(self.literal_string()?),
            "image" => Missing::Image(self.literal_string()?),
            "source" => Missing::Source(self.literal_string()?),
            "stop" | "error" => Missing::Stop,
            _ => return Err(self.fail(tr!(script_unknown_missing_source_action))),
        };
        self.need(";")?;
        Ok(value)
    }

    pub(super) fn layout(&mut self, preset: &Preset) -> Result<Layout, ScriptError> {
        let size = self.tuple()?;
        if size.len() != 2
            || size[0] < 1
            || size[1] < 1
            || i64::from(size[0]) * i64::from(size[1]) > 16 * 1024 * 1024
        {
            return Err(self.fail(tr!(script_invalid_layout_canvas)));
        }
        let mut layout = Layout {
            width: size[0] as u32,
            height: size[1] as u32,
            background: "transparent".into(),
            layers: vec![],
            fallback_sources: vec![],
        };
        self.need("{")?;
        while !self.take("}") {
            if self.take("background") {
                layout.background = self.literal_string()?;
                self.need(";")?;
                continue;
            }
            self.need("region")?;
            let name = self.literal_string()?;
            if layout.layers.iter().any(|layer| layer.name == name) {
                return Err(self.fail(tr!(duplicate_region_name)));
            }
            let mut layer = Layer {
                name,
                file: None,
                channel: None,
                process: preset.process.clone(),
                title: preset.title.clone(),
                window: false,
                follow: true,
                area: None,
                place: [0, 0, size[0], size[1]],
                shape: Shape::Rectangle,
                missing: preset.missing.clone(),
            };
            self.need("{")?;
            let mut has_source = false;
            while !self.take("}") {
                match self.ident()?.as_str() {
                    "source" => {
                        if has_source {
                            return Err(self.fail(tr!(duplicate_region_source)));
                        }
                        has_source = true;
                        match self.ident()?.as_str() {
                            "file" => layer.file = Some(self.file_source(false)?),
                            "ffmpeg" => layer.file = Some(self.file_source(true)?),
                            "channel" => layer.channel = Some(self.channel_source()?),
                            "window" => layer.window = true,
                            "screen" => layer.window = false,
                            _ => return Err(self.fail(tr!(unsupported_visual_source))),
                        }
                        self.need(";")?;
                    }
                    "window" => {
                        layer.process = None;
                        layer.title = None;
                        while !self.take(";") {
                            if self.take("process") {
                                layer.process = Some(self.literal_string()?);
                            } else if self.take("title") {
                                layer.title = Some(self.literal_string()?);
                            } else {
                                return Err(self.fail(tr!(script_layout_window_selector_required)));
                            }
                        }
                    }
                    "follow" => {
                        layer.follow = if self.take("true") {
                            true
                        } else {
                            self.need("false")?;
                            false
                        };
                        self.need(";")?;
                    }
                    "area" => layer.area = Some(self.area()?),
                    "shape" => layer.shape = self.shape()?,
                    "missing" => layer.missing = self.missing()?,
                    "place" => {
                        layer.place = self
                            .tuple()?
                            .try_into()
                            .map_err(|_| self.fail(tr!(script_place_coordinate_count)))?;
                        if layer.place[2] < 1 || layer.place[3] < 1 {
                            return Err(self.fail(tr!(script_invalid_output_region_size)));
                        }
                        self.need(";")?;
                    }
                    _ => return Err(self.fail(tr!(unknown_layout_property))),
                }
            }
            if (layer.channel.is_some() || layer.file.is_some())
                && layer.area.as_ref().is_some_and(|a| a.kind == "screen")
            {
                return Err(self.fail(tr!(script_media_screen_coordinates_unsupported)));
            }
            layout.layers.push(layer);
        }
        if layout.layers.is_empty() {
            return Err(self.fail(tr!(script_layout_region_required)));
        }
        let indices: HashMap<_, _> = layout
            .layers
            .iter()
            .enumerate()
            .map(|(i, layer)| (layer.name.as_str(), i))
            .collect();
        for layer in &layout.layers {
            let source = match &layer.missing {
                Missing::Source(name) => Some(
                    *indices
                        .get(name.as_str())
                        .ok_or_else(|| self.fail(&tr!(script_fallback_region_not_found, name)))?,
                ),
                _ => None,
            };
            layout.fallback_sources.push(source);
        }
        let mut visited = vec![None; layout.layers.len()];
        for start in 0..layout.layers.len() {
            let mut current = start;
            while let Some(next) = layout.fallback_sources[current] {
                if let Some(previous) = visited[current] {
                    if previous == start {
                        return Err(self.fail(tr!(script_circular_fallback_source)));
                    }
                    break;
                }
                visited[current] = Some(start);
                current = next;
            }
        }
        Ok(layout)
    }
}
