use super::*;
use std::{sync::mpsc::TryRecvError, time::Instant};

const FEEDBACK_DELAY: Duration = Duration::from_millis(120);

pub(super) fn folder_entries(path: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
    let mut files: Vec<_> = fs::read_dir(path)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let file = entry.path();
            let script = kind.is_file()
                && file.extension().is_some_and(|ext| {
                    ["rgs", "rgpreset", "json"]
                        .iter()
                        .any(|s| ext.eq_ignore_ascii_case(s))
                });
            (kind.is_dir() || script).then_some((file, kind.is_dir()))
        })
        .collect();
    files.sort_unstable_by(|(a, ad), (b, bd)| bd.cmp(ad).then_with(|| a.cmp(b)));
    Ok(files)
}

enum Loaded {
    File(Box<Document>),
    Folder(Vec<(PathBuf, bool)>),
}

struct Request {
    path: PathBuf,
    expand: bool,
    diagnostic: Option<ScriptError>,
}

#[derive(Default)]
pub(super) struct Loader {
    queue: VecDeque<Request>,
    active: Option<Receiver<Result<Loaded, String>>>,
    started: Option<Instant>,
    total: usize,
}

impl Loader {
    pub(super) fn pending(&self) -> bool {
        !self.queue.is_empty()
    }

    pub(super) fn progress(&self) -> Option<(String, usize, usize)> {
        let request = self.queue.front()?;
        if self.total == 1 && self.started?.elapsed() < FEEDBACK_DELAY {
            return None;
        }
        let name = request
            .path
            .file_name()
            .unwrap_or(request.path.as_os_str())
            .to_string_lossy();
        Some((
            tr!(script_opening_file, name),
            self.total - self.queue.len(),
            self.total,
        ))
    }

    pub(super) fn enqueue(&mut self, path: PathBuf, expand: bool, diagnostic: Option<ScriptError>) {
        if let Some(existing) = self.queue.iter_mut().find(|request| request.path == path) {
            if diagnostic.is_some() {
                existing.diagnostic = diagnostic;
            }
            return;
        }
        if self.queue.is_empty() {
            self.total = 0;
            self.started = Some(Instant::now());
        }
        self.queue.push_back(Request {
            path,
            expand,
            diagnostic,
        });
        self.total += 1;
    }

    fn next(&mut self) -> Option<(Request, Result<Loaded, String>)> {
        let request = self.queue.front()?;
        if self.active.is_none() {
            let path = request.path.clone();
            let (tx, rx) = sync_channel(1);
            let worker = thread::Builder::new()
                .name("script-open".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let result = if path.is_dir() {
                        folder_entries(&path).map(Loaded::Folder)
                    } else {
                        fs::read_to_string(&path)
                            .map(|text| Loaded::File(Box::new(Document::new(Some(path), text))))
                            .map_err(|e| e.to_string())
                    };
                    let _ = tx.send(result);
                });
            if let Err(e) = worker {
                return Some((self.queue.pop_front()?, Err(e.to_string())));
            }
            self.active = Some(rx);
        }
        let item = match self.active.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(tr!(script_worker_interrupted).into()),
            Ok(item) => item,
        };
        self.active = None;
        Some((self.queue.pop_front()?, item))
    }
}

impl ScriptTool {
    pub(super) fn queue_file(&mut self, path: PathBuf, diagnostic: Option<ScriptError>) {
        if let Some(index) = self
            .docs
            .iter()
            .position(|doc| doc.path.as_ref() == Some(&path))
        {
            self.current = index;
            if let Some(error) = diagnostic {
                self.docs[index].show_error(error);
            }
        } else {
            self.loader.enqueue(path, false, diagnostic);
        }
    }

    pub(super) fn poll_files(&mut self, ctx: &egui::Context) {
        if self.is_running() {
            return;
        }
        while let Some((request, item)) = self.loader.next() {
            match item {
                Ok(Loaded::Folder(files)) => {
                    self.layout
                        .loaded_folder(request.path, files, request.expand)
                }
                Ok(Loaded::File(mut doc)) => {
                    if let Some(error) = request.diagnostic {
                        doc.show_error(error);
                    }
                    if self.docs.len() == 1 && self.docs[0].path.is_none() && !self.docs[0].modified
                    {
                        self.docs[0] = *doc;
                        self.current = 0;
                    } else {
                        self.current = self.docs.len();
                        self.docs.push(*doc);
                    }
                    self.layout.query_finished();
                }
                Err(error) => self.error(tr!(open_failed_with_error, error)),
            }
        }
        if self.loader.pending() {
            ctx.request_repaint_after(Duration::from_millis(32));
        }
    }
}

type Analysis = Result<Vec<String>, ScriptError>;

pub(super) enum AfterCheck {
    Report,
    Run { debug: bool },
}

#[derive(Default)]
pub(super) struct Syntax {
    deadline: Option<Instant>,
    active: Option<(Instant, Receiver<Analysis>)>,
    pub(super) request: Option<AfterCheck>,
}

impl Syntax {
    pub(super) fn analyzing(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|(start, _)| start.elapsed() >= FEEDBACK_DELAY)
    }

    pub(super) fn submit(&mut self, request: AfterCheck) {
        self.request = Some(request);
        if self.active.is_none() || self.deadline.is_some() {
            self.deadline = Some(Instant::now());
        }
    }
}

impl Document {
    pub(super) fn show_error(&mut self, error: ScriptError) {
        self.syntax = Syntax::default();
        self.diagnostic = Some(error);
        self.marker = self.problem_position();
    }

    pub(super) fn schedule_check(&mut self) {
        self.syntax.request = None;
        self.syntax.deadline = Some(Instant::now() + Duration::from_millis(175));
    }

    pub(super) fn poll_check(&mut self, ctx: &egui::Context) -> Option<AfterCheck> {
        if let Some((_, receiver)) = &self.syntax.active {
            match receiver.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(32));
                    return None;
                }
                result => {
                    self.syntax.active = None;
                    if self.syntax.deadline.is_none() {
                        self.apply_check(result.unwrap_or_else(|_| {
                            Err(ScriptError::Execution(
                                tr!(script_worker_interrupted).into(),
                            ))
                        }));
                        return self.syntax.request.take();
                    }
                }
            }
        }
        let deadline = self.syntax.deadline?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return None;
        }
        let path = self.path.clone().unwrap_or_else(|| "new.rgpreset".into());
        let text = self.text.clone();
        let (tx, rx) = sync_channel(1);
        self.syntax.deadline = None;
        if let Err(error) = thread::Builder::new()
            .name("script-check".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let _ = tx.send(check_source(&text, &path));
            })
        {
            self.apply_check(Err(ScriptError::Execution(error.to_string())));
            return self.syntax.request.take();
        }
        self.syntax.active = Some((Instant::now(), rx));
        ctx.request_repaint_after(Duration::from_millis(32));
        None
    }

    pub(super) fn apply_check(&mut self, result: Analysis) {
        let previous = self.choices.get(self.preset);
        match result {
            Ok(choices) => {
                self.preset = previous
                    .and_then(|selected| choices.iter().position(|name| name == selected))
                    .unwrap_or(0);
                self.choices = choices;
                self.diagnostic = None;
            }
            Err(error) => {
                self.choices.clear();
                self.preset = 0;
                self.diagnostic = Some(error);
            }
        }
    }
}
