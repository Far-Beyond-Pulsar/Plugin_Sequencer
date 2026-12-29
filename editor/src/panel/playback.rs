//! Playing the sequence here, at the pace of the display.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::*;

use super::{refresh_millihertz, SequencerEditor, UI_WHILE_PLAYING};

impl SequencerEditor {
    pub(super) fn toggle_play(&mut self) {
        self.model.playing = !self.model.playing;
        if self.model.playing && self.model.time >= self.model.sequence.duration {
            self.model.time = 0;
        }
        self.last_frame = None;
    }

    /// Play from the window's next frame until playback stops.
    ///
    /// A frame moves the playhead, poses the level and redraws the lanes and
    /// monitor surfaces only: laying the window out again takes most of a
    /// frame. The rest of the panel follows every [`UI_WHILE_PLAYING`] and at
    /// each cut.
    pub(super) fn play_on_next_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // A dropped editor ends the loop.
            let _ = editor.update(cx, |editor, cx| editor.play_frame(window, cx));
        });
    }

    pub(super) fn play_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.playing {
            self.last_frame = None;
            cx.notify();
            return;
        }
        profiling::profile_scope!("sequencer::play_frame");
        let now = Instant::now();
        // The window asks for frames more often than the display shows them
        // (each repaint asks for another).
        let display = match refresh_millihertz(window, cx) {
            0 => 1.0 / 60.0,
            mhz => 1000.0 / f64::from(mhz),
        };
        let since = self
            .last_frame
            .map_or(display, |last| (now - last).as_secs_f64());
        if since < display * 0.75 {
            self.play_on_next_frame(window, cx);
            return;
        }
        self.last_frame = Some(now);
        self.model.play_for(since);
        {
            profiling::profile_scope!("sequencer::pose");
            self.model.pose();
        }
        {
            profiling::profile_scope!("sequencer::aim_program");
            self.aim_program();
        }
        let on_air = self.program_camera();
        let stale = now.duration_since(self.ui_drawn.0) >= UI_WHILE_PLAYING;
        if stale || on_air != self.ui_drawn.1 {
            cx.notify();
        } else {
            profiling::profile_scope!("sequencer::redraw_lanes");
            self.redraw_lanes(window, cx);
        }
        self.play_on_next_frame(window, cx);
    }

    /// Present each frame the program monitor publishes, without laying the
    /// window out again.
    pub(super) fn present_frames(
        &mut self,
        published: Arc<AtomicU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.presenting {
            return;
        }
        self.presenting = true;
        self.present_next_frame(published, 0, window, cx);
    }

    /// Look for a new monitor frame at each of the window's frames. A timer
    /// beats against the display and drops or doubles frames.
    pub(super) fn present_next_frame(
        &mut self,
        published: Arc<AtomicU64>,
        last: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // A dropped editor ends the loop.
            let _ = editor.update(cx, |editor, cx| {
                let now = published.load(Ordering::Acquire);
                if now != last {
                    window.refresh_buffers();
                }
                editor.present_next_frame(published, now, window, cx);
            });
        });
    }
}
