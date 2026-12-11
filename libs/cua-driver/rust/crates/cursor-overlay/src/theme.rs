// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Canonical cursor-theme semantics and `cua.default` runtime parameters.
//!
//! The default artwork is authored as a checked-in dotLottie archive and
//! compiled into the bounded artifact embedded by [`crate::theme_artifact`].
//! This module owns transport-neutral state and session colors. It does not
//! parse Lottie at runtime.

use serde::{Deserialize, Serialize};

pub use cua_driver_contract::{
    CursorAction, CursorDelivery as DeliveryModifier, CursorPlayback as PlaybackKind,
    CursorReducedMotion as ReducedMotion, CursorTarget as TargetModifier,
};

pub const DEFAULT_THEME_ID: &str = "cua.default";
pub const DEFAULT_THEME_VERSION: &str = "2.0.0";
pub const THEME_PROFILE: &str = "cua-driver-actions-v2";
pub const CANVAS_SIZE: f32 = 128.0;
/// Agent Watch fork (12-10): 33 points, down from 42, so the cursor covers less of a small window (30 read too small).
pub const DISPLAY_SIZE: f32 = 33.0;

/// The blue the `cua.default` artwork is drawn in: the parts in it take each session's fill.
pub const ARTWORK_PALETTE_KEY: [u8; 4] = [94, 192, 232, 255];

/// Blue: the first agent's cursor, and the cursor of calls made without a session.
pub const DEFAULT_CURSOR_FILL: [u8; 4] = [59, 130, 246, 255];
/// Orange: a second agent's cursor while the first one's is still on screen.
pub const SECOND_CURSOR_FILL: [u8; 4] = [249, 115, 22, 255];

/// Agent Watch fork (12-10): two colours only, where upstream hashed sessions into nine, so a person always
/// knows the colours: blue, and orange beside it.
const SESSION_CURSOR_FILLS: &[[u8; 4]] = &[DEFAULT_CURSOR_FILL, SECOND_CURSOR_FILL];

/// The colour each session's cursor took when it was created, by index into `SESSION_CURSOR_FILLS`.
fn session_slots() -> &'static std::sync::Mutex<std::collections::HashMap<String, usize>> {
    static SLOTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        std::sync::OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

/// Give a new session's cursor its colour, from the cursors already there (`others`): the first colour none
/// of them holds, else the one fewest hold. So the first agent is blue, a second beside it orange, and the
/// next agent blue again once the first has ended, whatever the sessions are called. A session keeps its
/// colour until [`release_session_fill`].
pub fn assign_session_fill<'a>(session_id: &str, others: impl IntoIterator<Item = &'a str>) {
    if session_id.is_empty() || session_id == "default" {
        return;
    }
    let mut slots = session_slots().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slots.contains_key(session_id) {
        return;
    }
    let mut held = vec![0usize; SESSION_CURSOR_FILLS.len()];
    for other in others {
        if let Some(&slot) = slots.get(other) {
            held[slot] += 1;
        }
    }
    let slot = (0..held.len()).min_by_key(|&slot| (held[slot], slot)).unwrap_or(0);
    slots.insert(session_id.to_owned(), slot);
}

/// The session ended: its colour is free for the next one.
pub fn release_session_fill(session_id: &str) {
    session_slots()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
}

/// Return the fill color for one session-owned cursor: the one it was given when its cursor was created
/// ([`assign_session_fill`]), else a stable pick from its name. The anonymous/default cursor is blue.
pub fn session_fill_rgba(session_id: &str) -> [u8; 4] {
    if session_id.is_empty() || session_id == "default" {
        return DEFAULT_CURSOR_FILL;
    }
    if let Some(&slot) = session_slots()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
    {
        return SESSION_CURSOR_FILLS[slot];
    }
    SESSION_CURSOR_FILLS[stable_session_index(session_id, SESSION_CURSOR_FILLS.len())]
}

pub fn session_fill_hex(session_id: &str) -> String {
    let [r, g, b, _] = session_fill_rgba(session_id);
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn stable_session_index(id: &str, count: usize) -> usize {
    let suffix = id
        .rfind(['-', '_', '.'])
        .map(|index| &id[index + 1..])
        .unwrap_or(id);
    if let Ok(number) = suffix.parse::<usize>() {
        if number > 0 {
            return (number - 1) % count;
        }
    }
    if suffix.len() == 1 {
        if let Some(character) = suffix.chars().next() {
            if character.is_ascii_alphabetic() {
                return (character.to_ascii_lowercase() as usize - b'a' as usize) % count;
            }
        }
    }

    let mut hash: u32 = 2_166_136_261;
    for character in id.chars() {
        hash ^= character as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash as usize % count
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CursorVisualState {
    pub requested_action: CursorAction,
    pub resolved_action: CursorAction,
    pub delivery: Option<DeliveryModifier>,
    pub target: Option<TargetModifier>,
    pub elapsed_secs: f64,
    /// Grace period remaining after a short tool call ends, so observe/key
    /// cues remain visible for at least one rendered frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending_secs: Option<f64>,
    pub reduced_motion: ReducedMotion,
    pub preempted_count: u64,
}

impl Default for CursorVisualState {
    fn default() -> Self {
        Self {
            requested_action: CursorAction::Idle,
            resolved_action: CursorAction::Idle,
            delivery: None,
            target: None,
            elapsed_secs: 0.0,
            ending_secs: None,
            reduced_motion: ReducedMotion::Auto,
            preempted_count: 0,
        }
    }
}

impl CursorVisualState {
    pub fn begin(
        &mut self,
        action: CursorAction,
        delivery: Option<DeliveryModifier>,
        target: Option<TargetModifier>,
    ) {
        if self.resolved_action != CursorAction::Idle && self.resolved_action != action {
            self.preempted_count = self.preempted_count.saturating_add(1);
        }
        self.requested_action = action;
        self.resolved_action = action;
        self.delivery = delivery;
        self.target = target;
        self.elapsed_secs = 0.0;
        self.ending_secs = None;
    }

    pub fn end(&mut self, action: CursorAction) {
        if self.resolved_action == action
            && matches!(action.playback(), PlaybackKind::Held | PlaybackKind::Loop)
        {
            self.ending_secs = Some(0.4);
        }
    }

    pub fn to_idle(&mut self) {
        self.requested_action = CursorAction::Idle;
        self.resolved_action = CursorAction::Idle;
        self.delivery = None;
        self.target = None;
        self.elapsed_secs = 0.0;
        self.ending_secs = None;
    }

    pub fn tick(&mut self, dt: f64) {
        let dt = dt.max(0.0);
        self.elapsed_secs = (self.elapsed_secs + dt).min(86_400.0);
        if let Some(remaining) = self.ending_secs {
            if remaining <= dt {
                self.to_idle();
                return;
            }
            self.ending_secs = Some(remaining - dt);
        }
        let action = self.resolved_action;
        if action.playback() == PlaybackKind::OneShot && self.elapsed_secs >= action.duration_secs()
        {
            self.to_idle();
        }
    }

    pub fn phase(&self) -> &'static str {
        match self.resolved_action.playback() {
            PlaybackKind::Resting | PlaybackKind::Loop => "loop",
            PlaybackKind::Held => "sustain",
            PlaybackKind::OneShot => "one_shot",
        }
    }

    pub fn frame(&self) -> u32 {
        let duration = self.resolved_action.duration_secs().max(1.0 / 30.0);
        let elapsed = match self.resolved_action.playback() {
            PlaybackKind::Resting | PlaybackKind::Loop | PlaybackKind::Held => {
                self.elapsed_secs.rem_euclid(duration)
            }
            PlaybackKind::OneShot => self.elapsed_secs.min(duration),
        };
        (elapsed * 30.0).floor() as u32
    }
}

/// Paint one frame of the embedded actions-v2 theme.
///
/// `anchor_x/y` is where the theme hotspot is drawn. `heading` and the
/// display scale pivot around that hotspot.
pub fn paint_default_theme(
    pm: &mut tiny_skia::Pixmap,
    visual: &CursorVisualState,
    anchor_x: f32,
    anchor_y: f32,
    heading: f32,
    backing_scale: f32,
    alpha: f32,
) {
    paint_default_theme_with_fill(
        pm,
        visual,
        anchor_x,
        anchor_y,
        heading,
        backing_scale,
        alpha,
        DEFAULT_CURSOR_FILL,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn paint_default_theme_with_fill(
    pm: &mut tiny_skia::Pixmap,
    visual: &CursorVisualState,
    anchor_x: f32,
    anchor_y: f32,
    heading: f32,
    backing_scale: f32,
    alpha: f32,
    fill_rgba: [u8; 4],
) {
    let theme = crate::theme_artifact::embedded_default_theme();
    crate::theme_artifact::paint_compiled_theme_with_tint(
        pm,
        &theme,
        visual,
        anchor_x,
        anchor_y,
        heading,
        backing_scale,
        alpha,
        Some(fill_rgba),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_uses_compact_33_point_footprint() {
        assert_eq!(DISPLAY_SIZE, 33.0);
    }

    #[test]
    fn default_cursor_is_blue() {
        assert_eq!(session_fill_rgba("default"), DEFAULT_CURSOR_FILL);
        assert_eq!(session_fill_hex("default"), "#3B82F6");
    }

    #[test]
    fn cursors_take_blue_then_orange_and_give_the_colour_back_when_they_end() {
        // Names whose hash would pick either colour: the order on screen decides, not the name.
        assign_session_fill("fill-test-anarlog-look", []);
        assert_eq!(session_fill_rgba("fill-test-anarlog-look"), DEFAULT_CURSOR_FILL);
        assign_session_fill("fill-test-second", ["fill-test-anarlog-look"]);
        assert_eq!(session_fill_rgba("fill-test-second"), SECOND_CURSOR_FILL);
        // A third beside both takes the colour fewest hold: blue, the first on a tie.
        assign_session_fill("fill-test-third", ["fill-test-anarlog-look", "fill-test-second"]);
        assert_eq!(session_fill_rgba("fill-test-third"), DEFAULT_CURSOR_FILL);
        // Asking again changes nothing.
        assign_session_fill("fill-test-second", []);
        assert_eq!(session_fill_rgba("fill-test-second"), SECOND_CURSOR_FILL);
        // The first ends: the next agent beside the second is blue again.
        release_session_fill("fill-test-anarlog-look");
        release_session_fill("fill-test-third");
        assign_session_fill("fill-test-next", ["fill-test-second"]);
        assert_eq!(session_fill_rgba("fill-test-next"), DEFAULT_CURSOR_FILL);
        for id in ["fill-test-second", "fill-test-next"] {
            release_session_fill(id);
        }
    }

    #[test]
    fn named_session_colors_are_stable_and_distinct() {
        assert_eq!(session_fill_rgba("agent-1"), session_fill_rgba("agent-1"));
        assert_ne!(session_fill_rgba("agent-1"), session_fill_rgba("agent-2"));
        assert_ne!(session_fill_rgba("agent-2"), DEFAULT_CURSOR_FILL);
    }

    #[test]
    fn default_cursor_uses_parameterized_fill_white_ink_and_matching_glow() {
        let mut pixmap = tiny_skia::Pixmap::new(256, 256).unwrap();
        paint_default_theme_with_fill(
            &mut pixmap,
            &CursorVisualState::default(),
            128.0,
            128.0,
            std::f32::consts::FRAC_PI_4,
            2.0,
            1.0,
            [12, 34, 56, 255],
        );

        let pixels = pixmap.data().chunks_exact(4).collect::<Vec<_>>();
        assert!(pixels.iter().any(|pixel| *pixel == [12, 34, 56, 255]));
        assert!(pixels.iter().any(|pixel| *pixel == [255, 255, 255, 255]));
        assert!(pixels.iter().any(|pixel| pixel[2] > pixel[1]
            && pixel[1] > pixel[0]
            && pixel[0] > 0
            && pixel[3] > 16
            && pixel[3] < 200));
    }

    #[test]
    fn matching_glow_surrounds_the_full_pointer_silhouette() {
        let mut pixmap = tiny_skia::Pixmap::new(256, 256).unwrap();
        let visual = CursorVisualState {
            reduced_motion: ReducedMotion::On,
            ..CursorVisualState::default()
        };
        paint_default_theme_with_fill(
            &mut pixmap,
            &visual,
            128.0,
            128.0,
            std::f32::consts::FRAC_PI_4,
            2.0,
            1.0,
            [12, 34, 56, 255],
        );

        let bounds = |predicate: &dyn Fn(&[u8]) -> bool| {
            let mut result = (u32::MAX, u32::MAX, 0, 0);
            for (index, pixel) in pixmap.data().chunks_exact(4).enumerate() {
                if predicate(pixel) {
                    let x = index as u32 % pixmap.width();
                    let y = index as u32 / pixmap.width();
                    result.0 = result.0.min(x);
                    result.1 = result.1.min(y);
                    result.2 = result.2.max(x);
                    result.3 = result.3.max(y);
                }
            }
            result
        };
        let body = bounds(&|pixel| pixel == [12, 34, 56, 255]);
        let glow = bounds(&|pixel| {
            pixel[2] > pixel[1]
                && pixel[1] > pixel[0]
                && pixel[0] > 0
                && pixel[3] > 8
                && pixel[3] < 220
        });

        assert!(
            glow.0 + 4 <= body.0,
            "glow should cover the pointer's left edge: body={body:?}, glow={glow:?}"
        );
        assert!(
            glow.1 + 4 <= body.1,
            "glow should cover the pointer's top edge: body={body:?}, glow={glow:?}"
        );
        assert!(
            glow.2 >= body.2 + 4,
            "glow should cover the pointer's right edge: body={body:?}, glow={glow:?}"
        );
        assert!(
            glow.3 >= body.3 + 4,
            "glow should cover the pointer's bottom edge: body={body:?}, glow={glow:?}"
        );
    }

    #[test]
    fn action_theme_ignores_host_owned_modifiers() {
        let mut base = tiny_skia::Pixmap::new(128, 128).unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(128, 128).unwrap();
        let base_visual = CursorVisualState {
            reduced_motion: ReducedMotion::On,
            ..CursorVisualState::default()
        };
        let visual = CursorVisualState {
            delivery: Some(DeliveryModifier::Foreground),
            target: Some(TargetModifier::Pixel),
            reduced_motion: ReducedMotion::On,
            ..CursorVisualState::default()
        };
        paint_default_theme_with_fill(
            &mut base,
            &base_visual,
            64.0,
            64.0,
            std::f32::consts::FRAC_PI_4,
            1.0,
            1.0,
            [12, 34, 56, 255],
        );
        paint_default_theme_with_fill(
            &mut pixmap,
            &visual,
            64.0,
            64.0,
            std::f32::consts::FRAC_PI_4,
            1.0,
            1.0,
            [12, 34, 56, 255],
        );

        assert_eq!(pixmap.data(), base.data());
    }

    #[test]
    fn one_shot_returns_to_idle() {
        let mut state = CursorVisualState::default();
        state.begin(CursorAction::Click, None, Some(TargetModifier::Pixel));
        state.tick(CursorAction::Click.duration_secs() + 0.01);
        assert_eq!(state.resolved_action, CursorAction::Idle);
        assert_eq!(state.target, None);
    }

    #[test]
    fn held_action_waits_for_matching_end() {
        let mut state = CursorVisualState::default();
        state.begin(CursorAction::Text, Some(DeliveryModifier::Foreground), None);
        state.tick(30.0);
        assert_eq!(state.resolved_action, CursorAction::Text);
        state.end(CursorAction::Click);
        assert_eq!(state.resolved_action, CursorAction::Text);
        state.end(CursorAction::Text);
        assert_eq!(state.resolved_action, CursorAction::Text);
        state.tick(0.41);
        assert_eq!(state.resolved_action, CursorAction::Idle);
    }

    #[test]
    fn every_action_renders_pixels_at_one_and_two_x() {
        for action in CursorAction::ALL {
            for scale in [1.0, 2.0] {
                let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
                let mut visual = CursorVisualState::default();
                visual.begin(
                    action,
                    Some(DeliveryModifier::Background),
                    Some(TargetModifier::Ax),
                );
                visual.elapsed_secs = action.duration_secs() * 0.4;
                paint_default_theme(&mut pm, &visual, 128.0, 128.0, 0.0, scale, 1.0);
                assert!(
                    pm.data().chunks_exact(4).any(|pixel| pixel[3] != 0),
                    "{} did not render at {scale}x",
                    action.as_str()
                );
            }
        }
    }
}
