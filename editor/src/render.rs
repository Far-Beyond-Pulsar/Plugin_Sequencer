//! Running a render queue: each entry becomes a movie job, and a render
//! process (the project's game, `--render-movie`) makes it, watched by one
//! editor task that shows its progress and can stop it.
//!
//! The job file is written into the entry's output folder, so a render can be
//! run again by hand. One queue renders at a time.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{
    spawn_named, TaskContext, TaskDescription, TaskDuration, ThreadRole, ThreadSpec,
};
use helio_pass_reference::{ReferenceSettings, REFERENCE_VIEW};
use parking_lot::Mutex;
use pulsar_movie::{MovieJob, Progress};
use sequencer_format::{Quality, RenderEntry, Sequence};

/// How often a cancel is looked for while the process is silent.
const POLL: Duration = Duration::from_millis(200);
/// Lines of the process's output kept to say why it failed.
const KEPT_LINES: usize = 40;

/// What the render in progress, or the last one, is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub running: bool,
    /// The entry being rendered, from 1, and how many there are.
    pub entry: usize,
    pub entries: usize,
    /// The whole queue, 0 to 1.
    pub progress: f32,
    /// The step, in words.
    pub line: String,
    /// The folders finished.
    pub finished: Vec<String>,
    pub error: Option<String>,
    pub cancelled: bool,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static REVISION: AtomicU64 = AtomicU64::new(0);
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn status() -> Status {
    STATUS.lock().clone().unwrap_or_default()
}

/// Changes whenever [`status`] does.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

fn update(change: impl FnOnce(&mut Status)) {
    change(STATUS.lock().get_or_insert_with(Status::default));
    REVISION.fetch_add(1, Ordering::AcqRel);
}

/// Ask the running render to stop; the task kills the process.
pub fn cancel() -> bool {
    let running = status().running;
    if running {
        CANCEL.store(true, Ordering::Release);
    }
    running
}

/// The job of `entry`, whose sequence is `sequence`. Its file goes into the
/// output folder, so the job's own output is that folder.
pub fn job(entry: &RenderEntry, sequence: &Sequence) -> Result<MovieJob, String> {
    entry.check()?;
    let fps = if entry.fps == 0 {
        sequence.fps
    } else {
        entry.fps
    };
    let (debug_view, draws) = match entry.quality {
        Quality::PathTraced => {
            // The tracer's own amount of work a frame, unless the project
            // changed it: then a moment gets more or fewer paths.
            let per_frame = u64::from(ReferenceSettings::default().paths_per_frame.max(1));
            let paths =
                u64::from(entry.paths_per_pixel) * u64::from(entry.width) * u64::from(entry.height);
            (
                Some(REFERENCE_VIEW),
                paths.div_ceil(per_frame).clamp(1, 65536) as u32,
            )
        }
        Quality::Draft | Quality::Final => (None, 1),
    };
    let mut value = serde_json::json!({
        "driver": sequencer_runtime::movie::DRIVER_ID,
        "driver_input": { "sequence": entry.sequence },
        "output": ".",
        "name": entry.name(),
        "width": entry.width,
        "height": entry.height,
        "frame_rate": { "numerator": fps },
        "first_frame": entry.first_frame,
        "samples": entry.samples,
        "exr": entry.exr,
        "video": entry.video,
        "audio": entry.audio,
        "overwrite": entry.overwrite,
        "draws_per_moment": draws,
    });
    if let Some(level) = &sequence.level {
        value["level"] = serde_json::json!(level);
    }
    if let Some(last) = entry.last_frame {
        value["last_frame"] = serde_json::json!(last);
    }
    if let Some(view) = debug_view {
        value["debug_view"] = serde_json::json!(view);
    }
    let job: MovieJob = serde_json::from_value(value).map_err(|e| e.to_string())?;
    job.check()
        .map_err(|e| format!("{}: {e}", entry.sequence))?;
    Ok(job)
}

/// Where the files of `entry` go.
pub fn output_folder(project: &Path, entry: &RenderEntry) -> PathBuf {
    project.join(&entry.output)
}

/// Write the job file of `entry`; its path.
fn prepare(project: &Path, entry: &RenderEntry) -> Result<PathBuf, String> {
    let sequence = sequencer_runtime::session::read(&entry.sequence)
        .map_err(|e| format!("{}: {e}", entry.sequence))?;
    let job = job(entry, &sequence)?;
    let folder = output_folder(project, entry);
    engine_fs::virtual_fs::create_dir_all(&folder)
        .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let path = folder.join(format!("{}.job.json", job.name));
    let bytes = serde_json::to_vec_pretty(&job).map_err(|e| e.to_string())?;
    engine_fs::virtual_fs::write_file_atomically(&path, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Render the enabled entries, one after the other, in an editor task.
pub fn start(project: PathBuf, entries: Vec<RenderEntry>) -> Result<usize, String> {
    let entries: Vec<RenderEntry> = entries.into_iter().filter(|e| e.enabled).collect();
    if entries.is_empty() {
        return Err("the render queue has no enabled entry".into());
    }
    for entry in &entries {
        entry.check()?;
    }
    {
        let mut status = STATUS.lock();
        if status.as_ref().is_some_and(|s| s.running) {
            return Err("a render is already running".into());
        }
        *status = Some(Status {
            running: true,
            entries: entries.len(),
            line: "Waiting to start".into(),
            ..Status::default()
        });
    }
    CANCEL.store(false, Ordering::Release);
    REVISION.fetch_add(1, Ordering::AcqRel);
    let count = entries.len();
    let title = format!("Render {count} movie{}", if count == 1 { "" } else { "s" });
    editor_task_queue::global().submit(
        TaskDescription::new(title, "sequencer", TaskDuration::Long),
        move |ctx| {
            let result = run(&ctx, &project, &entries);
            let cancelled = stopping(&ctx);
            if cancelled {
                ctx.mark_cancelled();
            }
            update(|status| {
                status.running = false;
                status.cancelled = cancelled;
                status.error = result.clone().err().filter(|_| !cancelled);
                status.line = match (&status.error, cancelled) {
                    (_, true) => "Cancelled".into(),
                    (Some(_), _) => "Failed".into(),
                    (None, _) => "Finished".into(),
                };
            });
            result
        },
    );
    Ok(count)
}

fn stopping(ctx: &TaskContext) -> bool {
    CANCEL.load(Ordering::Acquire) || ctx.is_cancelled()
}

/// Say where the queue is.
fn report(ctx: &TaskContext, index: usize, count: usize, within: f32, line: String) {
    let progress = (index as f32 + within.clamp(0.0, 1.0)) / count as f32;
    ctx.report_progress(progress, line.clone());
    update(|status| {
        status.entry = index + 1;
        status.progress = progress;
        status.line = line;
    });
}

fn run(ctx: &TaskContext, project: &Path, entries: &[RenderEntry]) -> Result<(), String> {
    ctx.set_phase("Preparing the project");
    report(ctx, 0, entries.len(), 0.0, "Preparing the project".into());
    let synced = pulsar_project::sync(project).map_err(|e| e.to_string())?;
    for problem in &synced.problems {
        ctx.warn(problem);
    }
    for (index, entry) in entries.iter().enumerate() {
        if stopping(ctx) {
            break;
        }
        let name = entry.name();
        ctx.set_phase(format!("Rendering {name}"));
        let job = prepare(project, entry)?;
        report(
            ctx,
            index,
            entries.len(),
            0.0,
            format!("{name}: building the game"),
        );
        render(ctx, project, &job, (index, entries.len()), &name)?;
        if !stopping(ctx) {
            let folder = output_folder(project, entry).display().to_string();
            update(|status| status.finished.push(folder));
        }
    }
    Ok(())
}

/// The command that runs the project's game as a render process.
fn command(project: &Path, job: &Path) -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args(["run", "--release", "--", "--render-movie"])
        .arg(job)
        .current_dir(project)
        .env("RUST_BACKTRACE", "1")
        // As Build & Run does: the game reads the project's loose content.
        .env(pulsar_content::EDITOR_RUN_ENV, "1")
        .env(
            "PULSAR_PIPELINE_CACHE",
            project
                .join(".pulsar")
                .join("cache")
                .join("pipeline_cache.bin"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Send each line of `pipe` to `lines`, from a thread of its own.
fn read_lines(name: &str, pipe: impl Read + Send + 'static, lines: Sender<String>) {
    spawn_named(
        ThreadSpec::new(name, ThreadRole::Io).owner("sequencer"),
        move || {
            let mut reader = BufReader::new(pipe);
            let mut line = Vec::new();
            // Bytes, so that a line that is not UTF-8 does not end the reading
            // and leave the process blocked on a full pipe.
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                if lines.send(text).is_err() {
                    break;
                }
                line.clear();
            }
        },
    );
}

fn render(
    ctx: &TaskContext,
    project: &Path,
    job: &Path,
    (index, count): (usize, usize),
    name: &str,
) -> Result<(), String> {
    let mut child: Child = command(project, job)
        .spawn()
        .map_err(|e| format!("cannot start cargo: {e}"))?;
    let (send, lines) = channel();
    if let Some(out) = child.stdout.take() {
        read_lines("sequencer-render-out", out, send.clone());
    }
    if let Some(err) = child.stderr.take() {
        read_lines("sequencer-render-err", err, send.clone());
    }
    drop(send);
    let mut kept: VecDeque<String> = VecDeque::new();
    let mut failed = None;
    let mut finished = false;
    loop {
        if stopping(ctx) {
            ui_build::runner::process_tree::kill_tree(&mut child);
            let _ = child.wait();
            return Ok(());
        }
        let line = match lines.recv_timeout(POLL) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let say = |within: f32, what: String| {
            report(ctx, index, count, within, format!("{name}: {what}"));
        };
        match Progress::parse(&line) {
            Some(Progress::Phase { name: phase }) => say(0.0, phase),
            Some(Progress::Started { total, skipped, .. }) => {
                ctx.info(format!("{name}: {total} frames, {skipped} already done"));
            }
            Some(Progress::Frame { done, total, .. }) => say(
                done as f32 / total.max(1) as f32,
                format!("frame {done} of {total}"),
            ),
            Some(Progress::Finished {
                written, output, ..
            }) => {
                finished = true;
                say(1.0, format!("{written} frames written"));
                ctx.info(format!("{name}: {output}"));
            }
            Some(Progress::Failed { message }) => failed = Some(message),
            None => {
                // The build's lines say what takes the time before the game
                // starts.
                let step = line.trim_start();
                if step.starts_with("Compiling ") || step.starts_with("Linking ") {
                    ctx.report_progress(index as f32 / count as f32, step.to_owned());
                    update(|status| status.line = format!("{name}: {step}"));
                }
                if kept.len() == KEPT_LINES {
                    kept.pop_front();
                }
                kept.push_back(line);
            }
        }
    }
    let exit = child.wait().map_err(|e| e.to_string())?;
    if let Some(message) = failed {
        return Err(format!("{name}: {message}"));
    }
    if exit.success() && finished {
        return Ok(());
    }
    for line in &kept {
        ctx.error(line);
    }
    Err(format!(
        "{name}: the render process ended ({exit}) without finishing; see the task's log"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence() -> Sequence {
        let mut sequence = Sequence::new("s");
        sequence.fps = 30;
        sequence.level = Some("levels/a.level".into());
        sequence
    }

    #[test]
    fn an_entry_becomes_a_job_of_the_sequence() {
        let mut entry = RenderEntry::new("cine/intro.sequence");
        let made = job(&entry, &sequence()).unwrap();
        assert_eq!(made.level.as_deref(), Some("levels/a.level"));
        assert_eq!(made.frame_rate.numerator, 30);
        assert_eq!(made.driver, sequencer_runtime::movie::DRIVER_ID);
        assert_eq!(made.name, "intro");
        assert_eq!((made.debug_view, made.draws_per_moment), (None, 1));
        assert!(made.audio);
        entry.fps = 24;
        entry.video = true;
        entry.width = 1001;
        assert!(job(&entry, &sequence()).is_err(), "video needs even sides");
    }

    #[test]
    fn a_path_traced_entry_draws_until_each_pixel_has_its_paths() {
        let mut entry = RenderEntry::new("a.sequence");
        entry.set_quality(Quality::PathTraced);
        let made = job(&entry, &sequence()).unwrap();
        assert_eq!(made.debug_view, Some(REFERENCE_VIEW));
        let per_frame = u64::from(ReferenceSettings::default().paths_per_frame);
        assert_eq!(
            u64::from(made.draws_per_moment),
            (256 * 1920 * 1080_u64).div_ceil(per_frame)
        );
    }

    #[test]
    fn an_empty_queue_starts_nothing() {
        let mut off = RenderEntry::new("a.sequence");
        off.enabled = false;
        assert!(start(PathBuf::from("."), vec![off]).is_err());
    }
}
