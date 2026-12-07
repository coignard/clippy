// This file is part of Clippy.
//
// Copyright (c) 2026  René Coignard <contact@renecoignard.com>
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

mod glance;
mod notepad;
mod slumber;

use std::collections::VecDeque;
use std::mem;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use fastrand::Rng;

use crate::animation::{Animation, Frame, IdleLevel, Playback};
use crate::assets::{ANIMATIONS, CLIPPIT};
use crate::geometry::{Rect, Size};
use crate::graphics::Canvas;
use crate::settings::Settings;
use crate::sound::Sound;

use glance::Glance;
pub(crate) use glance::{Look, Side};
use notepad::{Notepad, Wish};
use slumber::Slumber;

const ROUNDS_PER_IDLE_LEVEL: usize = 3;
const TYPING_PAUSE: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    Absent,
    Arriving,
    Present,
    Leaving,
}

pub(crate) struct Character {
    state: State,
    queue: VecDeque<Act>,
    departure: Option<Departure>,
    pointer: Pointer,
    field: FieldState,
    typing_until: Option<Instant>,
    beckoned: Option<Animation>,
    trick: Option<Animation>,
    sounds: Vec<Sound>,
    idleness: Idleness,
    bedtime: bool,
    visiting: bool,
    rng: Rng,
    idle_pause: RangeInclusive<Duration>,
    animation_timeout: Duration,
    attention_span: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Departure {
    animation: Animation,
    by: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FieldState {
    #[default]
    Closed,
    Open(Side),
    Focused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pointer {
    #[default]
    Away,
    Over {
        since: Instant,
    },
    Ignored,
}

#[derive(Default)]
struct Idleness {
    level: IdleLevel,
    rounds: usize,
    round: Vec<Animation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Act {
    animation: Animation,
    length: Length,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Length {
    Limited,
    Whole,
    UntilNeeded,
}

#[derive(Default)]
enum State {
    #[default]
    Absent,
    Arriving(Playback<'static>),
    Resting {
        pose: Playback<'static>,
        idle_at: Instant,
    },
    Performing {
        playback: Playback<'static>,
        wrap_up_at: Option<Instant>,
        yielding: bool,
    },
    Idling(Playback<'static>),
    Attentive(Glance),
    Notepad(Notepad),
    Asleep(Slumber),
    Leaving(Playback<'static>),
}

impl Character {
    pub(crate) fn new(settings: &Settings, rng: Rng) -> Self {
        Self {
            state: State::Absent,
            queue: VecDeque::new(),
            departure: None,
            pointer: Pointer::Away,
            field: FieldState::Closed,
            typing_until: None,
            beckoned: None,
            trick: None,
            sounds: Vec::new(),
            idleness: Idleness::default(),
            bedtime: false,
            visiting: false,
            rng,
            idle_pause: settings.idle_pause.clone(),
            animation_timeout: settings.animation_timeout,
            attention_span: settings.attention_span,
        }
    }

    pub(crate) fn size() -> Size {
        ANIMATIONS.frame_size()
    }

    pub(crate) fn presence(&self) -> Presence {
        if self.departure.is_some() {
            return Presence::Leaving;
        }
        match self.state {
            State::Absent => Presence::Absent,
            State::Arriving(_) => Presence::Arriving,
            State::Resting { .. }
            | State::Performing { .. }
            | State::Idling(_)
            | State::Attentive(_)
            | State::Notepad(_)
            | State::Asleep(_) => Presence::Present,
            State::Leaving(_) => Presence::Leaving,
        }
    }

    pub(crate) fn arrive(&mut self, animation: Animation, now: Instant) {
        self.disturb();
        if self.departure.take().is_some() {
            return;
        }
        self.state = match mem::take(&mut self.state) {
            State::Leaving(hiding)
                if animation == Animation::Show
                    && hiding.plays(ANIMATIONS.clip(Animation::Hide)) =>
            {
                let showing = hiding.reversed(ANIMATIONS.clip(Animation::Show), now);
                self.sounds.extend(showing.frame().sound);
                State::Arriving(showing)
            }
            State::Absent | State::Leaving(_) => State::Arriving(self.start(animation, now)),
            state => state,
        };
    }

    pub(crate) fn leave(&mut self, animation: Animation, by: Option<Instant>) {
        if matches!(self.state, State::Absent | State::Leaving(_)) {
            return;
        }
        let by = match (self.departure.and_then(|departure| departure.by), by) {
            (Some(earlier), Some(later)) => Some(earlier.min(later)),
            (earlier, later) => earlier.or(later),
        };
        self.departure = Some(Departure { animation, by });
        self.queue.clear();
        if let State::Arriving(playback)
        | State::Performing { playback, .. }
        | State::Idling(playback) = &mut self.state
        {
            playback.exit();
        }
    }

    pub(crate) fn say_goodbye(&mut self) {
        let farewell = self
            .rng
            .choice(Animation::FAREWELLS)
            .expect("Clippy should know how to say goodbye");
        self.leave(farewell, None);
    }

    pub(crate) fn play(&mut self, animation: Animation) {
        self.perform(Act {
            animation,
            length: Length::Limited,
        });
    }

    fn perform(&mut self, act: Act) {
        if matches!(self.presence(), Presence::Arriving | Presence::Present) {
            self.queue.push_back(act);
            self.disturb();
            self.wrap_up_idling();
            self.make_way();
        }
    }

    pub(crate) fn beckon(&mut self, balloon: Side, asked_for: bool) {
        let (pointing, looking) = match balloon {
            Side::Above => (Animation::GestureUp, Animation::LookUp),
            Side::Below => (Animation::GestureDown, Animation::LookDown),
        };
        let ways: &[Animation] = if asked_for {
            &[pointing, looking]
        } else {
            &[
                pointing,
                Animation::GetAttention,
                Animation::Searching,
                Animation::Knock,
                Animation::Exclaim,
            ]
        };
        let fresh: Vec<Animation> = ways
            .iter()
            .copied()
            .filter(|&animation| Some(animation) != self.beckoned)
            .collect();
        let animation = self
            .rng
            .choice(fresh)
            .expect("Clippy should know more than one way to beckon");
        self.beckoned = Some(animation);
        self.perform(Act {
            animation,
            length: Length::Whole,
        });
    }

    pub(crate) fn celebrate(&mut self) {
        if let State::Performing { playback, .. } | State::Idling(playback) = &mut self.state {
            playback.hurry();
        }
        self.queue.clear();
        self.play(Animation::Congratulate);
    }

    pub(crate) fn stop_celebrating(&mut self) {
        self.queue
            .retain(|act| act.animation != Animation::Congratulate);
        if let State::Performing { playback, .. } = &mut self.state
            && playback.plays(ANIMATIONS.clip(Animation::Congratulate))
        {
            playback.hurry();
        }
    }

    pub(crate) fn is_busy_with(&self, animation: Animation) -> bool {
        let performing = match &self.state {
            State::Performing { playback, .. } => playback.plays(ANIMATIONS.clip(animation)),
            _ => false,
        };
        performing || self.queue.iter().any(|act| act.animation == animation)
    }

    pub(crate) fn animate(&mut self) {
        let trick = Animation::random_trick(&mut self.rng);
        self.show_off(trick);
    }

    pub(crate) fn show_off(&mut self, trick: Animation) {
        self.trick = Some(trick);
        self.perform(Act {
            animation: trick,
            length: Length::UntilNeeded,
        });
    }

    pub(crate) fn is_showing_off(&self) -> bool {
        self.trick.is_some_and(|trick| self.is_busy_with(trick))
    }

    pub(crate) fn set_hovered(&mut self, hovered: bool, now: Instant) {
        if hovered {
            self.pointer = Pointer::Over { since: now };
            self.rouse();
        } else {
            self.pointer = Pointer::Away;
            if let State::Resting { idle_at, .. } = &mut self.state {
                *idle_at = now + random_pause(&mut self.rng, &self.idle_pause);
            }
        }
    }

    pub(crate) fn set_field(&mut self, field: FieldState) {
        if field == FieldState::Focused && self.field != FieldState::Focused {
            self.make_way();
        }
        self.field = field;
        if field != FieldState::Focused {
            self.typing_until = None;
        }
    }

    pub(crate) fn set_bedtime(&mut self, bedtime: bool) {
        self.bedtime = bedtime;
    }

    pub(crate) fn set_visiting(&mut self, visiting: bool) {
        self.visiting = visiting;
    }

    pub(crate) fn scribble(&mut self, now: Instant) {
        if self.field != FieldState::Focused {
            return;
        }
        self.typing_until = Some(now + TYPING_PAUSE);
        if let State::Notepad(notepad) = &mut self.state {
            notepad.notice_typing(now);
        }
    }

    pub(crate) fn rouse(&mut self) {
        self.disturb();
        self.wrap_up_idling();
    }

    fn disturb(&mut self) {
        self.idleness = Idleness::default();
    }

    pub(crate) fn advance(&mut self, now: Instant) {
        if let Pointer::Over { since } = self.pointer
            && now >= since + self.attention_span
        {
            self.pointer = Pointer::Ignored;
        }
        let wanted = self.wanted_look();
        let wish = self.notepad_wish(now);
        let drowsiness = self.drowsiness();
        match &mut self.state {
            State::Attentive(glance) => {
                glance.hold(wanted == Some(glance.look()), now);
                glance.advance(now);
            }
            State::Notepad(notepad) => notepad.advance(wish, now, &mut self.rng, &mut self.sounds),
            State::Asleep(slumber) => {
                slumber.advance(drowsiness, now, &mut self.rng, &mut self.sounds);
            }
            _ => {}
        }
        if self.bedtime {
            self.wrap_up_idling();
        }
        if let State::Performing {
            playback,
            wrap_up_at: Some(wrap_up_at),
            ..
        } = &mut self.state
            && now >= *wrap_up_at
        {
            playback.exit();
        }
        if let State::Performing { playback, .. } = &mut self.state {
            playback.vanish(self.visiting);
        }
        if let Some(playback) = self.state.playback_mut() {
            playback.advance(now, &mut self.rng, &mut self.sounds);
        }
        if let Some(Departure {
            animation,
            by: Some(by),
        }) = self.departure
            && now >= by
        {
            self.departure = None;
            self.state = self.set_off(animation, now);
        }
        self.state = match mem::take(&mut self.state) {
            State::Leaving(playback) if playback.is_finished() => State::Absent,
            State::Performing { playback, .. }
                if playback.is_finished() && !playback.frame().shows_clippy() =>
            {
                self.queue.clear();
                State::Absent
            }
            State::Arriving(playback)
            | State::Performing { playback, .. }
            | State::Idling(playback)
                if playback.is_finished() =>
            {
                let idle_at = now + random_pause(&mut self.rng, &self.idle_pause);
                self.rest(playback, idle_at, now)
            }
            State::Attentive(glance) if glance.is_over() => self.settle_down(now),
            State::Notepad(notepad) if notepad.is_away() => self.settle_down(now),
            State::Asleep(slumber) if slumber.is_awake() => self.settle_down(now),
            State::Resting { pose, idle_at } => self.rest(pose, idle_at, now),
            state => state,
        };
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let departure = self.departure.and_then(|departure| departure.by);
        self.state_deadline().into_iter().chain(departure).min()
    }

    fn state_deadline(&self) -> Option<Instant> {
        match &self.state {
            State::Absent => None,
            State::Resting { pose, .. } if pose.is_returning() => pose.deadline(),
            State::Resting { idle_at, .. } => Some(*idle_at),
            State::Attentive(glance) => {
                let ignoring = match (glance.look(), self.pointer) {
                    (Look::AtThePointer, Pointer::Over { since }) => {
                        Some(since + self.attention_span)
                    }
                    _ => None,
                };
                glance.deadline().into_iter().chain(ignoring).min()
            }
            State::Notepad(notepad) => notepad.deadline(),
            State::Asleep(slumber) => slumber.deadline(),
            State::Performing {
                playback,
                wrap_up_at,
                ..
            } => {
                let wrap_up = wrap_up_at.filter(|_| !playback.is_exiting());
                playback.deadline().into_iter().chain(wrap_up).min()
            }
            State::Arriving(playback) | State::Idling(playback) | State::Leaving(playback) => {
                playback.deadline()
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_writing(&self) -> bool {
        matches!(&self.state, State::Notepad(notepad) if notepad.is_writing())
    }

    #[cfg(test)]
    pub(crate) fn is_waiting_with_the_pad(&self) -> bool {
        matches!(&self.state, State::Notepad(notepad) if notepad.is_waiting())
    }

    #[cfg(test)]
    pub(crate) fn look(&self) -> Option<Look> {
        match &self.state {
            State::Attentive(glance) => Some(glance.look()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_asleep(&self) -> bool {
        matches!(self.state, State::Asleep(_))
    }

    #[cfg(test)]
    pub(crate) fn is_performing(&self) -> bool {
        matches!(self.state, State::Performing { .. })
    }

    pub(crate) fn take_sounds(&mut self) -> Vec<Sound> {
        mem::take(&mut self.sounds)
    }

    pub(crate) fn render(&self) -> Option<Canvas> {
        self.frame().map(draw)
    }

    fn frame(&self) -> Option<&'static Frame> {
        self.state.frame()
    }

    fn wanted_look(&self) -> Option<Look> {
        if !self.queue.is_empty() || self.departure.is_some() {
            return None;
        }
        match (self.field, self.pointer) {
            (FieldState::Open(side), _) => Some(Look::AtTheBalloon(side)),
            (FieldState::Closed, Pointer::Over { .. }) => Some(Look::AtThePointer),
            (FieldState::Focused, _) | (FieldState::Closed, Pointer::Away | Pointer::Ignored) => {
                None
            }
        }
    }

    fn notepad_wish(&self, now: Instant) -> Wish {
        if !self.queue.is_empty() || self.departure.is_some() || self.field != FieldState::Focused {
            Wish::PutAway
        } else if self.typing_until.is_some_and(|until| now < until) {
            Wish::Write
        } else {
            Wish::Wait
        }
    }

    fn drowsiness(&self) -> slumber::Wish {
        let needed = !self.queue.is_empty()
            || self.departure.is_some()
            || self.field == FieldState::Focused
            || self.wanted_look().is_some();
        match (needed, self.bedtime) {
            (false, true) => slumber::Wish::Sleep,
            _ if self.wanted_look() == Some(Look::AtThePointer) => {
                slumber::Wish::Wake(slumber::Manner::Gently)
            }
            _ => slumber::Wish::Wake(slumber::Manner::AtOnce),
        }
    }

    fn settle_down(&mut self, now: Instant) -> State {
        let idle_at = now + random_pause(&mut self.rng, &self.idle_pause);
        let pose = self.start(Animation::RestPose, now);
        self.rest(pose, idle_at, now)
    }

    fn rest(&mut self, mut pose: Playback<'static>, idle_at: Instant, now: Instant) -> State {
        if pose.is_finished()
            && !pose.is_at_start()
            && !is_at_rest(pose.frame())
            && !self.stays_put(idle_at, now)
        {
            pose.return_to_start(now);
        }
        if pose.is_returning() {
            return State::Resting { pose, idle_at };
        }
        let held = pose.is_finished().then(|| pose.frame());
        let mut state = self.go_on(pose, idle_at, now);
        if let Some(held) = held
            && !matches!(state, State::Resting { .. })
            && state
                .frame()
                .is_some_and(|frame| frame.images == held.images)
        {
            state.skip_first_hold(now);
        }
        state
    }

    fn stays_put(&self, idle_at: Instant, now: Instant) -> bool {
        self.departure.is_none()
            && self.queue.is_empty()
            && self.field != FieldState::Focused
            && self.wanted_look().is_none()
            && !self.bedtime
            && now < idle_at
    }

    fn go_on(&mut self, pose: Playback<'static>, idle_at: Instant, now: Instant) -> State {
        if let Some(Departure { animation, .. }) = self.departure.take() {
            self.set_off(animation, now)
        } else if let Some(Act { animation, length }) = self.queue.pop_front() {
            let playback = self.start(animation, now);
            match length {
                Length::Limited => State::Performing {
                    playback,
                    wrap_up_at: Some(now + self.animation_timeout),
                    yielding: false,
                },
                Length::Whole | Length::UntilNeeded => State::Performing {
                    playback: playback.whole(),
                    wrap_up_at: None,
                    yielding: length == Length::UntilNeeded,
                },
            }
        } else if self.field == FieldState::Focused {
            let notepad = Notepad::take_out(now);
            self.sounds.extend(notepad.frame().sound);
            State::Notepad(notepad)
        } else if let Some(look) = self.wanted_look() {
            State::Attentive(Glance::new(look, now))
        } else if self.bedtime {
            let slumber = Slumber::doze_off(now, &mut self.rng);
            self.sounds.extend(slumber.frame().sound);
            State::Asleep(slumber)
        } else if now >= idle_at {
            let idle = self.idleness.next(&mut self.rng);
            State::Idling(self.start(idle, now))
        } else {
            State::Resting { pose, idle_at }
        }
    }

    fn set_off(&mut self, animation: Animation, now: Instant) -> State {
        self.pointer = Pointer::Away;
        let playback = match &self.state {
            State::Arriving(showing)
                if animation == Animation::Hide
                    && showing.plays(ANIMATIONS.clip(Animation::Show)) =>
            {
                let hiding = showing.reversed(ANIMATIONS.clip(Animation::Hide), now);
                self.sounds.extend(hiding.frame().sound);
                hiding
            }
            _ => self.start(animation, now),
        };
        State::Leaving(playback.vanishing())
    }

    fn start(&mut self, animation: Animation, now: Instant) -> Playback<'static> {
        let playback = Playback::start(ANIMATIONS.clip(animation), now);
        self.sounds.extend(playback.frame().sound);
        playback
    }

    fn wrap_up_idling(&mut self) {
        if let State::Idling(playback) = &mut self.state {
            playback.exit();
        }
    }

    fn make_way(&mut self) {
        if let State::Performing {
            playback,
            yielding: true,
            ..
        } = &mut self.state
        {
            playback.exit();
        }
    }
}

impl State {
    fn frame(&self) -> Option<&'static Frame> {
        match self {
            State::Attentive(glance) => Some(glance.frame()),
            State::Notepad(notepad) => Some(notepad.frame()),
            State::Asleep(slumber) => Some(slumber.frame()),
            state => state.playback().map(Playback::frame),
        }
    }

    fn skip_first_hold(&mut self, now: Instant) {
        match self {
            State::Absent | State::Resting { .. } => {}
            State::Attentive(glance) => glance.skip_first_hold(now),
            State::Notepad(notepad) => notepad.skip_first_hold(now),
            State::Asleep(slumber) => slumber.skip_first_hold(now),
            State::Arriving(playback)
            | State::Performing { playback, .. }
            | State::Idling(playback)
            | State::Leaving(playback) => playback.skip_first_hold(now),
        }
    }

    fn playback(&self) -> Option<&Playback<'static>> {
        match self {
            State::Absent | State::Attentive(_) | State::Notepad(_) | State::Asleep(_) => None,
            State::Arriving(playback)
            | State::Resting { pose: playback, .. }
            | State::Performing { playback, .. }
            | State::Idling(playback)
            | State::Leaving(playback) => Some(playback),
        }
    }

    fn playback_mut(&mut self) -> Option<&mut Playback<'static>> {
        match self {
            State::Absent | State::Attentive(_) | State::Notepad(_) | State::Asleep(_) => None,
            State::Arriving(playback)
            | State::Resting { pose: playback, .. }
            | State::Performing { playback, .. }
            | State::Idling(playback)
            | State::Leaving(playback) => Some(playback),
        }
    }
}

impl Idleness {
    fn next(&mut self, rng: &mut Rng) -> Animation {
        if self.round.is_empty() {
            if self.rounds == ROUNDS_PER_IDLE_LEVEL {
                self.level = self.level.deeper();
                self.rounds = 0;
            }
            self.round = ANIMATIONS.idles(self.level).to_vec();
            rng.shuffle(&mut self.round);
            self.rounds += 1;
        }
        self.round
            .pop()
            .expect("every idle level should have animations")
    }
}

pub fn portrait() -> Canvas {
    draw(&ANIMATIONS.clip(Animation::RestPose).frames[0])
}

fn draw(frame: &Frame) -> Canvas {
    let mut canvas = Canvas::new(Character::size());
    for placed in frame.images.iter().rev() {
        let image = &CLIPPIT.images[placed.image];
        let size = image.size();
        canvas.draw(
            image,
            Rect::new(0, 0, size.width, size.height),
            placed.x,
            placed.y,
        );
    }
    canvas
}

fn is_at_rest(frame: &Frame) -> bool {
    frame.images == ANIMATIONS.clip(Animation::RestPose).frames[0].images
}

fn random_pause(rng: &mut Rng, range: &RangeInclusive<Duration>) -> Duration {
    let (shortest, longest) = (*range.start(), *range.end());
    shortest + longest.saturating_sub(shortest).mul_f64(rng.f64())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::animation::Clip;

    fn character(settings: &Settings) -> Character {
        Character::new(settings, Rng::with_seed(42))
    }

    fn settle(
        character: &mut Character,
        mut now: Instant,
        until: impl Fn(&Character) -> bool,
    ) -> Instant {
        character.advance(now);
        while !until(character) {
            now = character
                .deadline()
                .expect("Clippy should have something scheduled");
            character.advance(now);
        }
        now
    }

    fn is_idling(character: &Character) -> bool {
        matches!(character.state, State::Idling(_))
    }

    fn is_resting(character: &Character) -> bool {
        matches!(character.state, State::Resting { .. })
    }

    fn is_present(character: &Character) -> bool {
        character.presence() == Presence::Present
    }

    fn is_wrapping_up(character: &Character) -> bool {
        matches!(
            &character.state,
            State::Performing { playback, .. } if playback.is_exiting()
        )
    }

    fn idle_levels(clippy: &mut Character, mut now: Instant, count: usize) -> Vec<IdleLevel> {
        let mut levels = Vec::new();
        for _ in 0..count {
            now = settle(clippy, now, is_idling);
            let State::Idling(playback) = &clippy.state else {
                unreachable!("settle stops once Clippy idles")
            };
            let level = clippy.idleness.level;
            let played = ANIMATIONS
                .idles(level)
                .iter()
                .any(|&idle| std::ptr::eq(ANIMATIONS.clip(idle), playback.clip()));
            assert!(played, "an idle outside {level:?}");
            levels.push(level);
            now = settle(clippy, now, is_resting);
        }
        levels
    }

    #[test]
    fn idling_deepens_round_by_round_until_disturbed() {
        let settings = Settings {
            idle_pause: Duration::from_secs(1)..=Duration::from_secs(1),
            ..Settings::default()
        };
        let mut clippy = character(&settings);
        clippy.arrive(Animation::Show, Instant::now());
        let now = settle(&mut clippy, Instant::now(), is_present);
        let levels = idle_levels(&mut clippy, now, 30);
        assert!(levels[..9].iter().all(|&level| level == IdleLevel::Short));
        assert!(levels[9..21].iter().all(|&level| level == IdleLevel::Long));
        assert!(levels[21..].iter().all(|&level| level == IdleLevel::Deep));
        clippy.rouse();
        assert_eq!(idle_levels(&mut clippy, now, 1), [IdleLevel::Short]);
    }

    #[test]
    fn requested_animation_interrupts_idling() {
        let mut clippy = character(&Settings::default());
        clippy.arrive(Animation::Show, Instant::now());
        let now = settle(&mut clippy, Instant::now(), is_idling);
        clippy.play(Animation::Wave);
        settle(&mut clippy, now, |clippy| {
            matches!(clippy.state, State::Performing { .. })
        });
        assert!(clippy.queue.is_empty());
    }

    #[test]
    fn endless_animations_wrap_up_after_the_timeout() {
        let settings = Settings {
            animation_timeout: Duration::from_secs(2),
            ..Settings::default()
        };
        let mut clippy = character(&settings);
        clippy.arrive(Animation::Show, Instant::now());
        let now = settle(&mut clippy, Instant::now(), is_present);
        clippy.play(Animation::Thinking);
        let wrap_up = settle(&mut clippy, now, is_wrapping_up);
        assert_eq!(wrap_up, now + Duration::from_secs(2));
        settle(&mut clippy, wrap_up, is_resting);
    }

    fn present(settings: &Settings) -> (Character, Instant) {
        let mut clippy = character(settings);
        clippy.arrive(Animation::Show, Instant::now());
        let now = settle(&mut clippy, Instant::now(), is_present);
        (clippy, now)
    }

    fn image(character: &Character) -> Option<usize> {
        character.frame()?.images.first().map(|placed| placed.image)
    }

    fn looks(character: &Character, look: Look) -> bool {
        matches!(&character.state, State::Attentive(glance) if glance.look() == look)
    }

    fn holds(character: &Character, look: Look, held: usize) -> bool {
        looks(character, look) && image(character) == Some(held)
    }

    #[test]
    fn hovering_raises_the_brows_until_the_pointer_leaves() {
        let (mut clippy, entered) = present(&Settings::default());
        clippy.set_hovered(true, entered);
        let now = settle(&mut clippy, entered, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
        assert_eq!(now - entered, Duration::from_millis(200));
        assert_eq!(clippy.deadline(), Some(entered + Duration::from_mins(1)));
        clippy.set_hovered(false, now);
        let lowered = settle(&mut clippy, now, is_resting);
        assert_eq!(lowered - now, Duration::from_millis(300));
        assert_eq!(image(&clippy), Some(0));
    }

    #[test]
    fn hovering_wraps_up_idling_before_raising_the_brows() {
        let (mut clippy, now) = present(&Settings::default());
        let now = settle(&mut clippy, now, is_idling);
        clippy.set_hovered(true, now);
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
    }

    #[test]
    fn a_pointer_that_stays_too_long_gets_ignored() {
        let settings = Settings {
            attention_span: Duration::from_secs(10),
            ..Settings::default()
        };
        let (mut clippy, now) = present(&settings);
        clippy.set_hovered(true, now);
        let bored = settle(&mut clippy, now, is_resting);
        assert!(bored >= now + Duration::from_secs(10));
        let idling = settle(&mut clippy, bored, is_idling);
        clippy.set_hovered(false, idling);
        clippy.set_hovered(true, idling);
        settle(&mut clippy, idling, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
    }

    #[test]
    fn requested_animations_lower_the_brows_first() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_hovered(true, now);
        let now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
        clippy.play(Animation::Wave);
        let now = settle(&mut clippy, now, |clippy| {
            matches!(clippy.state, State::Performing { .. })
        });
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
    }

    #[test]
    fn an_open_field_draws_the_eyes_more_than_the_pointer() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_hovered(true, now);
        clippy.set_field(FieldState::Open(Side::Above));
        let now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtTheBalloon(Side::Above), 169)
        });
        assert_eq!(clippy.deadline(), None);
        clippy.set_field(FieldState::Closed);
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
    }

    #[test]
    fn looking_down_at_the_balloon_looks_back_up_the_same_way() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Open(Side::Below));
        let mut now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtTheBalloon(Side::Below), 112)
        });
        clippy.set_field(FieldState::Closed);
        let looking_down: Vec<Option<usize>> = ANIMATIONS
            .clip(Animation::LookDown)
            .frames
            .iter()
            .map(|frame| frame.images.first().map(|placed| placed.image))
            .collect();
        clippy.advance(now);
        while !is_resting(&clippy) {
            assert!(looking_down.contains(&image(&clippy)));
            now = clippy.deadline().unwrap();
            clippy.advance(now);
        }
    }

    #[test]
    fn a_balloon_moving_to_the_other_side_turns_the_eyes_through_the_rest_pose() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Open(Side::Below));
        let now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtTheBalloon(Side::Below), 112)
        });
        clippy.set_field(FieldState::Open(Side::Above));
        settle(&mut clippy, now, |clippy| image(clippy) == Some(0));
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtTheBalloon(Side::Above), 169)
        });
    }

    #[test]
    fn writing_keeps_up_with_every_keystroke() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Focused);
        let mut now = settle(&mut clippy, now, Character::is_waiting_with_the_pad);
        clippy.scribble(now);
        clippy.advance(now);
        let started = settle(&mut clippy, now, Character::is_writing);
        assert!(started - now <= Duration::from_millis(200));
        now = started;
        let typing_ends = now + Duration::from_secs(5);
        while now < typing_ends {
            clippy.scribble(now);
            now += Duration::from_millis(250);
            clippy.advance(now);
            assert!(
                clippy.is_writing(),
                "Clippy stopped writing while you typed"
            );
        }
    }

    #[test]
    fn losing_the_keyboard_puts_the_notepad_away_and_looks_up() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Focused);
        let now = settle(&mut clippy, now, Character::is_waiting_with_the_pad);
        clippy.scribble(now);
        let now = settle(&mut clippy, now, Character::is_writing);
        clippy.set_field(FieldState::Open(Side::Above));
        let looking = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtTheBalloon(Side::Above), 169)
        });
        assert!(looking - now < Duration::from_secs(3));
    }

    #[test]
    fn requested_animations_wait_for_the_notepad_to_go_away() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Focused);
        let now = settle(&mut clippy, now, Character::is_waiting_with_the_pad);
        clippy.play(Animation::Wave);
        let now = settle(&mut clippy, now, |clippy| {
            matches!(clippy.state, State::Performing { .. })
        });
        settle(&mut clippy, now, Character::is_waiting_with_the_pad);
    }

    #[test]
    fn celebrating_waits_for_the_notepad_to_go_away() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Focused);
        let now = settle(&mut clippy, now, Character::is_waiting_with_the_pad);
        clippy.set_field(FieldState::Closed);
        clippy.celebrate();
        clippy.advance(now);
        assert!(matches!(clippy.state, State::Notepad(_)));
        settle(&mut clippy, now, |clippy| {
            matches!(&clippy.state, State::Performing { playback, .. }
                if playback.plays(ANIMATIONS.clip(Animation::Congratulate)))
        });
    }

    #[test]
    fn congratulations_cut_a_beckon_short_without_skipping_frames() {
        let rest = &ANIMATIONS.clip(Animation::RestPose).frames[0].images;
        let congratulate = ANIMATIONS.clip(Animation::Congratulate);
        for beckon in [
            Animation::GetAttention,
            Animation::GestureUp,
            Animation::GestureDown,
            Animation::Searching,
            Animation::Knock,
            Animation::Exclaim,
            Animation::LookUp,
            Animation::LookDown,
        ] {
            for steps in 0..ANIMATIONS.clip(beckon).frames.len() {
                let (mut clippy, mut now) = present(&Settings::default());
                clippy.perform(Act {
                    animation: beckon,
                    length: Length::Whole,
                });
                clippy.advance(now);
                for _ in 0..steps {
                    now = clippy.deadline().unwrap();
                    clippy.advance(now);
                }
                if !clippy.is_busy_with(beckon) {
                    break;
                }
                let mut last = clippy.frame().unwrap();
                clippy.celebrate();
                clippy.advance(now);
                let start = now;
                while !matches!(&clippy.state, State::Performing { playback, .. }
                    if playback.plays(congratulate))
                {
                    last = clippy.frame().unwrap();
                    now = clippy.deadline().unwrap();
                    clippy.advance(now);
                }
                assert_eq!(&last.images, rest, "{beckon:?} after {steps} frames");
                assert!(
                    now - start <= Duration::from_millis(1800),
                    "{beckon:?} after {steps} frames took {:?}",
                    now - start
                );
            }
        }
    }

    fn congratulating_frame(character: &Character) -> Option<usize> {
        let State::Performing { playback, .. } = &character.state else {
            return None;
        };
        let frames = &ANIMATIONS.clip(Animation::Congratulate).frames;
        frames
            .iter()
            .position(|frame| std::ptr::eq(frame, playback.frame()))
    }

    #[test]
    fn called_off_congratulations_wind_to_the_nearer_end_without_skipping_frames() {
        let rest = &ANIMATIONS.clip(Animation::RestPose).frames[0].images;
        let last = ANIMATIONS.clip(Animation::Congratulate).frames.len() - 1;
        for steps in 0..last {
            let (mut clippy, now) = present(&Settings::default());
            clippy.celebrate();
            let mut now = settle(&mut clippy, now, |clippy| {
                congratulating_frame(clippy).is_some()
            });
            for _ in 0..steps {
                now = clippy.deadline().unwrap();
                clippy.advance(now);
            }
            let called_off = now;
            let mut path = vec![congratulating_frame(&clippy).unwrap()];
            clippy.stop_celebrating();
            while clippy.is_busy_with(Animation::Congratulate) {
                now = clippy.deadline().unwrap();
                clippy.advance(now);
                if let Some(frame) = congratulating_frame(&clippy)
                    && path.last() != Some(&frame)
                {
                    path.push(frame);
                }
            }
            let end = *path.last().unwrap();
            assert!(end == 0 || end == last, "after {steps} steps: {path:?}");
            assert!(
                path.windows(2)
                    .all(|pair| pair[0].abs_diff(pair[1]) == 1 && (pair[1] < pair[0]) == (end == 0)),
                "after {steps} steps: {path:?}"
            );
            assert_eq!(&clippy.frame().unwrap().images, rest);
            assert!(
                now - called_off < Duration::from_secs(1),
                "after {steps} steps it took {:?}",
                now - called_off
            );
        }
    }

    #[test]
    fn calling_off_congratulations_still_waiting_their_turn_drops_them() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.perform(Act {
            animation: Animation::GetAttention,
            length: Length::Whole,
        });
        clippy.advance(now);
        clippy.celebrate();
        clippy.stop_celebrating();
        assert!(!clippy.is_busy_with(Animation::Congratulate));
        assert!(clippy.is_busy_with(Animation::GetAttention));
    }

    #[test]
    fn congratulations_cut_idling_short() {
        let (mut clippy, now) = present(&Settings {
            idle_pause: Duration::ZERO..=Duration::ZERO,
            ..Settings::default()
        });
        let now = settle(&mut clippy, now, is_idling);
        clippy.celebrate();
        let started = settle(&mut clippy, now, |clippy| {
            matches!(&clippy.state, State::Performing { playback, .. }
                if playback.plays(ANIMATIONS.clip(Animation::Congratulate)))
        });
        assert!(started - now <= Duration::from_millis(1200));
    }

    #[test]
    fn beckoning_points_at_the_balloon_and_never_repeats_itself() {
        let (mut clippy, _) = present(&Settings::default());
        let mut seen = Vec::new();
        for _ in 0..10 {
            clippy.beckon(Side::Above, false);
            let played = clippy.queue.pop_back().unwrap().animation;
            assert_ne!(seen.last(), Some(&played));
            seen.push(played);
        }
        for beckon in [
            Animation::GetAttention,
            Animation::GestureUp,
            Animation::Searching,
            Animation::Knock,
            Animation::Exclaim,
        ] {
            assert!(seen.contains(&beckon), "{beckon:?}");
        }
        assert!(seen.iter().all(|&played| matches!(
            played,
            Animation::GetAttention
                | Animation::GestureUp
                | Animation::Searching
                | Animation::Knock
                | Animation::Exclaim
        )));
        let below: Vec<Animation> = (0..10)
            .map(|_| {
                clippy.beckon(Side::Below, false);
                clippy.queue.pop_back().unwrap().animation
            })
            .collect();
        assert!(below.contains(&Animation::GestureDown));
        assert!(!below.contains(&Animation::GestureUp));
    }

    #[test]
    fn beckoning_plays_the_whole_animation_however_long_it_takes() {
        let (mut clippy, mut now) = present(&Settings {
            animation_timeout: Duration::from_secs(1),
            ..Settings::default()
        });
        clippy.perform(Act {
            animation: Animation::Searching,
            length: Length::Whole,
        });
        clippy.advance(now);
        let started = now;
        let looking_left = &ANIMATIONS.clip(Animation::Searching).frames[32].images;
        let mut looked_left = false;
        while clippy.is_busy_with(Animation::Searching) {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
            looked_left |= clippy
                .frame()
                .is_some_and(|frame| &frame.images == looking_left);
        }
        assert!(looked_left);
        assert!(now - started > Duration::from_secs(6));
    }

    #[test]
    fn beckoning_at_what_was_asked_for_only_looks_or_points_at_it() {
        let (mut clippy, _) = present(&Settings::default());
        for (side, ways) in [
            (Side::Above, [Animation::GestureUp, Animation::LookUp]),
            (Side::Below, [Animation::GestureDown, Animation::LookDown]),
        ] {
            let played: Vec<Animation> = (0..6)
                .map(|_| {
                    clippy.beckon(side, true);
                    clippy.queue.pop_back().unwrap().animation
                })
                .collect();
            assert!(
                played.iter().all(|played| ways.contains(played)),
                "{played:?}"
            );
            assert!(ways.iter().all(|way| played.contains(way)), "{played:?}");
        }
    }

    #[test]
    fn leaving_forgets_requested_animations() {
        let mut clippy = character(&Settings::default());
        let now = Instant::now();
        clippy.arrive(Animation::Show, now);
        clippy.play(Animation::Wave);
        clippy.leave(Animation::Hide, None);
        assert!(clippy.queue.is_empty());
        clippy.play(Animation::Wave);
        assert!(clippy.queue.is_empty());
    }

    #[test]
    fn arriving_while_leaving_turns_clippy_back() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.play(Animation::Wave);
        let now = settle(&mut clippy, now, Character::is_performing);
        clippy.leave(Animation::Hide, None);
        assert_eq!(clippy.presence(), Presence::Leaving);
        clippy.arrive(Animation::Show, now);
        assert_eq!(clippy.presence(), Presence::Present);
        clippy.leave(Animation::Hide, None);
        let now = settle(&mut clippy, now, is_leaving);
        clippy.arrive(Animation::Show, now);
        assert_eq!(clippy.presence(), Presence::Arriving);
        settle(&mut clippy, now, is_present);
    }

    fn is_leaving(character: &Character) -> bool {
        matches!(character.state, State::Leaving(_))
    }

    #[test]
    fn leaving_waits_for_the_current_animation_to_end() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.play(Animation::GetAttention);
        let started = settle(&mut clippy, now, Character::is_performing);
        let length: Duration = ANIMATIONS
            .clip(Animation::GetAttention)
            .frames
            .iter()
            .skip(1)
            .map(|frame| frame.duration)
            .sum();
        clippy.leave(Animation::Hide, None);
        assert_eq!(clippy.presence(), Presence::Leaving);
        let leaving = settle(&mut clippy, started, is_leaving);
        assert!(leaving >= started + length);
        assert_eq!(image(&clippy), Some(0));
    }

    #[test]
    fn leaving_lowers_the_brows_and_puts_the_notepad_away_first() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_hovered(true, now);
        let now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
        clippy.leave(Animation::Hide, None);
        let leaving = settle(&mut clippy, now, is_leaving);
        assert_eq!(leaving - now, Duration::from_millis(300));

        let (mut clippy, now) = present(&Settings::default());
        clippy.set_field(FieldState::Focused);
        let now = settle(&mut clippy, now, Character::is_waiting_with_the_pad);
        clippy.leave(Animation::Hide, None);
        let leaving = settle(&mut clippy, now, is_leaving);
        assert!(leaving - now >= Duration::from_millis(500));
    }

    #[test]
    fn quitting_overrides_a_pending_hide() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.play(Animation::Wave);
        let now = settle(&mut clippy, now, Character::is_performing);
        clippy.leave(Animation::Hide, None);
        clippy.leave(Animation::GoodBye, None);
        settle(&mut clippy, now, is_leaving);
        let State::Leaving(playback) = &clippy.state else {
            unreachable!("settle stops once Clippy leaves")
        };
        assert!(playback.plays(ANIMATIONS.clip(Animation::GoodBye)));
    }

    #[test]
    fn a_hurried_departure_cuts_a_long_trick_short() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.play(Animation::SendMail);
        let started = settle(&mut clippy, now, Character::is_performing);
        let by = started + Duration::from_secs(1);
        clippy.leave(Animation::Hide, Some(by));
        assert_eq!(clippy.deadline(), Some(by).min(clippy.state_deadline()));
        let leaving = settle(&mut clippy, started, is_leaving);
        assert!(leaving <= by);
    }

    #[test]
    fn tricks_asked_for_play_to_the_end_however_long_they_take() {
        for field in [
            FieldState::Closed,
            FieldState::Open(Side::Above),
            FieldState::Focused,
        ] {
            let (mut clippy, mut now) = present(&Settings {
                animation_timeout: Duration::from_secs(1),
                ..Settings::default()
            });
            clippy.set_field(field);
            for _ in 0..20 {
                clippy.animate();
                now = settle(&mut clippy, now, Character::is_performing);
                while clippy.is_showing_off() {
                    assert!(!is_wrapping_up(&clippy), "{field:?}, {:?}", clippy.trick);
                    now = clippy.deadline().unwrap();
                    clippy.advance(now);
                }
            }
        }
    }

    #[test]
    fn a_trick_wraps_up_once_clippy_is_needed() {
        let needs: [fn(&mut Character); 3] = [
            |clippy| clippy.beckon(Side::Above, false),
            |clippy| clippy.set_field(FieldState::Focused),
            Character::animate,
        ];
        for (i, need) in needs.into_iter().enumerate() {
            let (mut clippy, now) = present(&Settings::default());
            clippy.animate();
            let now = settle(&mut clippy, now, Character::is_performing);
            need(&mut clippy);
            clippy.advance(now);
            assert!(is_wrapping_up(&clippy), "need {i}");
        }
    }

    #[test]
    fn the_rest_pose_is_held_once_between_animations() {
        let (mut clippy, mut now) = present(&Settings {
            idle_pause: Duration::ZERO..=Duration::ZERO,
            ..Settings::default()
        });
        clippy.set_field(FieldState::Open(Side::Above));
        clippy.animate();
        clippy.animate();
        let mut shown = Vec::new();
        while let Some(next) = clippy.deadline() {
            let frame = clippy.frame().unwrap();
            if !shown
                .last()
                .is_some_and(|&(last, _): &(&Frame, _)| last.images == frame.images)
            {
                shown.push((frame, Duration::ZERO));
            }
            shown.last_mut().unwrap().1 += next - now;
            now = next;
            clippy.advance(now);
        }
        let resting = &ANIMATIONS.clip(Animation::RestPose).frames[0];
        for &(frame, held) in &shown[1..shown.len() - 1] {
            if frame.images == resting.images {
                assert!(held <= resting.duration, "{held:?}");
            }
        }
    }

    #[test]
    fn a_shifted_pose_is_kept_until_clippy_shifts_back_to_react() {
        let (mut clippy, now) = present(&Settings {
            idle_pause: Duration::from_hours(1)..=Duration::from_hours(1),
            ..Settings::default()
        });
        clippy.perform(Act {
            animation: Animation::IdleHeadScratch,
            length: Length::Whole,
        });
        let now = settle(&mut clippy, now, is_resting);
        let frames = &ANIMATIONS.clip(Animation::IdleHeadScratch).frames;
        let shifted = &frames[frames.len() - 1].images;
        let later = now + Duration::from_mins(30);
        clippy.advance(later);
        assert_eq!(&clippy.frame().unwrap().images, shifted);
        clippy.set_hovered(true, later);
        let mut shown = vec![shifted.clone()];
        let mut now = later;
        clippy.advance(now);
        loop {
            let images = &clippy.frame().unwrap().images;
            if shown.last() != Some(images) {
                shown.push(images.clone());
            }
            if looks(&clippy, Look::AtThePointer) {
                break;
            }
            now = clippy.deadline().unwrap();
            clippy.advance(now);
        }
        let resting = &ANIMATIONS.clip(Animation::RestPose).frames[0].images;
        assert_eq!(
            shown,
            [shifted, &frames[0].images, resting].map(Clone::clone)
        );
        assert!(now - later <= Duration::from_millis(200));
    }

    #[test]
    fn showing_while_hiding_turns_back_from_the_same_picture() {
        let hide = ANIMATIONS.clip(Animation::Hide);
        let show = ANIMATIONS.clip(Animation::Show);
        let pictures = |clip: &Clip| -> Vec<Option<usize>> {
            clip.frames
                .iter()
                .map(|frame| frame.images.first().map(|placed| placed.image))
                .collect()
        };
        let mut reversed = pictures(hide);
        reversed.reverse();
        assert_eq!(pictures(show), reversed);

        for steps in 0..hide.frames.len() - 1 {
            let (mut clippy, now) = present(&Settings::default());
            clippy.leave(Animation::Hide, None);
            let mut now = settle(&mut clippy, now, is_leaving);
            for _ in 0..steps {
                now = clippy.deadline().unwrap();
                clippy.advance(now);
            }
            let before = image(&clippy);
            clippy.arrive(Animation::Show, now);
            assert_eq!(clippy.presence(), Presence::Arriving);
            assert_eq!(image(&clippy), before);
            settle(&mut clippy, now, is_present);
        }
    }

    #[test]
    fn hiding_at_once_shrinks_away_from_the_middle_of_a_trick() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.play(Animation::GetAttention);
        let mut now = settle(&mut clippy, now, Character::is_performing);
        for _ in 0..3 {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
        }
        assert!(clippy.is_performing());
        clippy.leave(Animation::Hide, Some(now));
        clippy.advance(now);
        let State::Leaving(playback) = &clippy.state else {
            panic!("Clippy should set off at once");
        };
        assert!(playback.plays(ANIMATIONS.clip(Animation::Hide)));
        assert_eq!(image(&clippy), Some(0));
    }

    #[test]
    fn hiding_at_once_while_showing_turns_back_from_the_same_picture() {
        let show = ANIMATIONS.clip(Animation::Show);
        for steps in 0..show.frames.len() - 1 {
            let mut clippy = character(&Settings::default());
            let mut now = Instant::now();
            clippy.arrive(Animation::Show, now);
            for _ in 0..steps {
                now = clippy.deadline().unwrap();
                clippy.advance(now);
            }
            let before = image(&clippy);
            clippy.leave(Animation::Hide, Some(now));
            clippy.advance(now);
            assert!(is_leaving(&clippy), "after {steps} steps");
            assert_eq!(image(&clippy), before, "after {steps} steps");
            settle(&mut clippy, now, is_absent);
        }
    }

    #[test]
    fn turning_back_before_leaving_keeps_watching_the_pointer() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.set_hovered(true, now);
        let now = settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
        clippy.leave(Animation::Hide, None);
        clippy.advance(now);
        clippy.arrive(Animation::Show, now);
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
    }

    #[test]
    fn greeting_and_goodbye_make_sounds_once() {
        let mut clippy = character(&Settings::default());
        clippy.arrive(Animation::Greeting, Instant::now());
        let now = settle(&mut clippy, Instant::now(), is_present);
        assert_ne!(clippy.take_sounds(), Vec::new());
        assert_eq!(clippy.take_sounds(), Vec::new());
        clippy.leave(Animation::GoodBye, None);
        settle(&mut clippy, now, is_absent);
        assert_ne!(clippy.take_sounds(), Vec::new());
    }

    fn is_absent(character: &Character) -> bool {
        character.presence() == Presence::Absent
    }

    #[test]
    fn a_farewell_ends_once_clippy_is_out_of_sight() {
        let resting = &ANIMATIONS.clip(Animation::RestPose).frames[0];
        for animation in [Animation::SendMail, Animation::EmptyTrash] {
            let frames = &ANIMATIONS.clip(animation).frames;
            let vanishes = frames
                .iter()
                .position(|frame| !frame.shows_clippy())
                .unwrap();
            let from = usize::from(frames[0].images == resting.images);
            let gone: Duration = frames[from..vanishes]
                .iter()
                .map(|frame| frame.duration)
                .sum();
            let (mut clippy, now) = present(&Settings::default());
            clippy.leave(animation, None);
            let leaving = settle(&mut clippy, now, is_leaving);
            let absent = settle(&mut clippy, leaving, is_absent);
            assert_eq!(absent - leaving, gone, "{animation:?}");
        }
    }

    const SQUINTING: usize = 612;
    const GETTING_UP: usize = 647;

    fn settle_within(
        character: &mut Character,
        mut now: Instant,
        limit: Duration,
        until: impl Fn(&Character) -> bool,
    ) -> Instant {
        let start = now;
        character.advance(now);
        while !until(character) {
            now = character.deadline().unwrap();
            assert!(now <= start + limit, "Clippy took longer than {limit:?}");
            character.advance(now);
        }
        now
    }

    fn sound_asleep(character: &Character) -> bool {
        matches!(&character.state, State::Asleep(slumber) if slumber.is_sound_asleep())
    }

    fn sleepy() -> (Character, Instant) {
        let settings = Settings {
            idle_pause: Duration::from_hours(1)..=Duration::from_hours(1),
            ..Settings::default()
        };
        let (mut clippy, now) = present(&settings);
        clippy.set_bedtime(true);
        (clippy, now)
    }

    #[test]
    fn bedtime_sends_clippy_to_sleep_at_once_and_keeps_him_there() {
        let (mut clippy, now) = sleepy();
        let asleep = settle_within(&mut clippy, now, Duration::from_secs(5), sound_asleep);
        let mut later = asleep;
        while later < asleep + Duration::from_mins(30) {
            later = clippy.deadline().unwrap();
            clippy.advance(later);
            assert!(clippy.is_asleep());
        }
        clippy.advance(asleep + Duration::from_hours(5));
        assert!(clippy.is_asleep());
    }

    #[test]
    fn a_pointer_wakes_clippy_gently_and_he_dozes_off_once_it_leaves() {
        let (mut clippy, now) = sleepy();
        let mut now = settle(&mut clippy, now, sound_asleep);
        clippy.set_hovered(true, now);
        let mut pictures = Vec::new();
        while clippy.look() != Some(Look::AtThePointer) {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
            pictures.extend(image(&clippy));
        }
        let squinting = pictures.iter().position(|&picture| picture == SQUINTING);
        let getting_up = pictures.iter().position(|&picture| picture == GETTING_UP);
        assert!(
            squinting < getting_up && squinting.is_some(),
            "{pictures:?}"
        );
        clippy.set_hovered(false, now);
        settle_within(&mut clippy, now, Duration::from_secs(10), sound_asleep);
    }

    #[test]
    fn clippy_wakes_up_once_bedtime_is_over() {
        let (mut clippy, now) = sleepy();
        let now = settle(&mut clippy, now, sound_asleep);
        clippy.set_bedtime(false);
        settle_within(&mut clippy, now, Duration::from_secs(5), is_resting);
    }

    #[test]
    fn a_reminder_wakes_clippy_and_he_goes_back_to_sleep() {
        let (mut clippy, now) = sleepy();
        let now = settle(&mut clippy, now, sound_asleep);
        clippy.beckon(Side::Above, false);
        let now = settle_within(
            &mut clippy,
            now,
            Duration::from_secs(5),
            Character::is_performing,
        );
        settle_within(&mut clippy, now, Duration::from_secs(10), sound_asleep);
    }

    #[test]
    fn a_reminder_wakes_clippy_at_once() {
        let (mut clippy, now) = sleepy();
        let mut now = settle(&mut clippy, now, sound_asleep);
        let called = now;
        clippy.beckon(Side::Above, false);
        let mut pictures = Vec::new();
        while !clippy.is_performing() {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
            pictures.extend(image(&clippy));
        }
        assert!(now - called <= Duration::from_secs(1), "{:?}", now - called);
        assert!(pictures.contains(&GETTING_UP), "{pictures:?}");
        assert!(!pictures.contains(&SQUINTING), "{pictures:?}");
    }

    #[test]
    fn a_trick_asked_for_wakes_clippy_at_once() {
        let (mut clippy, now) = sleepy();
        let mut now = settle(&mut clippy, now, sound_asleep);
        let asked = now;
        clippy.rouse();
        clippy.animate();
        let mut pictures = Vec::new();
        while !clippy.is_performing() {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
            pictures.extend(image(&clippy));
        }
        assert!(now - asked <= Duration::from_secs(1), "{:?}", now - asked);
        assert!(!pictures.contains(&SQUINTING), "{pictures:?}");
    }

    #[test]
    fn a_reminder_hurries_clippy_up_while_a_pointer_wakes_him_gently() {
        let (mut clippy, now) = sleepy();
        let mut now = settle(&mut clippy, now, sound_asleep);
        clippy.set_hovered(true, now);
        while image(&clippy) != Some(SQUINTING) {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
        }
        let called = now;
        clippy.beckon(Side::Above, false);
        clippy.advance(now);
        while !clippy.is_performing() {
            now = clippy.deadline().unwrap();
            clippy.advance(now);
        }
        assert!(now - called <= Duration::from_secs(1), "{:?}", now - called);
    }

    #[test]
    fn bedtime_waits_for_a_glance_and_cuts_an_idle_short() {
        let (mut clippy, now) = sleepy();
        clippy.set_hovered(true, now);
        settle(&mut clippy, now, |clippy| {
            holds(clippy, Look::AtThePointer, 91)
        });
        assert!(!matches!(clippy.state, State::Asleep(_)));

        let (mut clippy, now) = present(&Settings::default());
        let now = settle(&mut clippy, now, is_idling);
        clippy.set_bedtime(true);
        settle_within(&mut clippy, now, Duration::from_secs(15), sound_asleep);
    }

    #[test]
    fn a_visiting_clippy_stays_gone_once_his_trick_takes_him_away() {
        for trick in [Animation::SendMail, Animation::EmptyTrash] {
            let (mut clippy, now) = present(&Settings::default());
            clippy.set_visiting(true);
            clippy.show_off(trick);
            let now = settle(&mut clippy, now, Character::is_performing);
            settle(&mut clippy, now, |clippy| {
                let gone = clippy.presence() == Presence::Absent;
                assert!(gone || clippy.is_performing(), "{trick:?}");
                gone
            });
            assert_eq!(clippy.render(), None, "{trick:?}");
        }
    }

    #[test]
    fn a_welcome_clippy_comes_back_from_his_trick() {
        let (mut clippy, now) = present(&Settings::default());
        clippy.show_off(Animation::SendMail);
        let now = settle(&mut clippy, now, Character::is_performing);
        settle(&mut clippy, now, |clippy| {
            assert_eq!(clippy.presence(), Presence::Present);
            !clippy.is_performing()
        });
        assert!(image(&clippy).is_some());
    }

    #[test]
    fn goodbyes_vary_between_every_farewell() {
        let mut said = HashSet::new();
        for seed in 0..30 {
            let mut clippy = Character::new(&Settings::default(), Rng::with_seed(seed));
            clippy.arrive(Animation::Show, Instant::now());
            let now = settle(&mut clippy, Instant::now(), is_present);
            clippy.say_goodbye();
            settle(&mut clippy, now, is_leaving);
            let State::Leaving(playback) = &clippy.state else {
                unreachable!("settle stops once Clippy leaves")
            };
            said.extend(
                Animation::FAREWELLS
                    .into_iter()
                    .filter(|&farewell| playback.plays(ANIMATIONS.clip(farewell))),
            );
        }
        assert_eq!(said, HashSet::from(Animation::FAREWELLS));
    }
}
