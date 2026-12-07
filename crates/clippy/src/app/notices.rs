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

use std::mem;

use crate::balloon::{Content, Press};
use crate::plugin::{Due, Noticed, Urgency};
use crate::shortcut::Shortcut;

#[derive(Default)]
pub(super) struct Board {
    due: Vec<Due>,
    shown: Option<Due>,
    press: Press,
    ticked: Option<Ticked>,
}

struct Ticked {
    before: Due,
    after: Due,
    task: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Released {
    Checked(Due),
    Unchecked,
    Toggled(Due, usize),
    Clicked(Due, usize),
}

impl Board {
    pub(super) fn interrupt(&mut self) -> Option<Due> {
        self.press = Press::default();
        self.ticked = None;
        self.shown.take()
    }

    pub(super) fn is_displayed(&self) -> bool {
        self.shown.is_some() || self.ticked.is_some()
    }

    pub(super) fn shortcut(&self) -> Option<Shortcut> {
        self.shown.as_ref()?.notice.shortcut
    }

    pub(super) fn check_shortcut(&self) -> Option<Shortcut> {
        self.shown.as_ref()?.notice.check_shortcut
    }

    pub(super) fn urgency(&self) -> Urgency {
        self.shown
            .as_ref()
            .map_or(Urgency::Normal, |due| due.notice.urgency)
    }

    pub(super) fn celebrated(&self) -> Option<&Due> {
        self.ticked.as_ref().map(|ticked| &ticked.after)
    }

    pub(super) fn press(&mut self, item: usize) {
        let controls = match (&self.ticked, &self.shown) {
            (Some(ticked), _) if ticked.unticks_with(item) => boxes(&ticked.after.notice),
            (Some(_), _) | (None, None) => 0,
            (None, Some(due)) => boxes(&due.notice) + due.notice.buttons.len(),
        };
        self.press.begin(item, controls);
    }

    pub(super) fn drag(&mut self, inside: bool) {
        self.press.drag(inside);
    }

    pub(super) fn release(&mut self, inside: bool) -> Option<Released> {
        let item = self.press.release(inside)?;
        if let Some(ticked) = self.ticked.take_if(|ticked| ticked.unticks_with(item)) {
            self.shown = Some(ticked.before);
            return Some(Released::Unchecked);
        }
        let due = self.shown.clone()?;
        if let Some(button) = item.checked_sub(boxes(&due.notice)) {
            return Some(Released::Clicked(due, button));
        }
        let tasks = &due.notice.tasks;
        let completes = tasks.get(item).is_some_and(|(_, done)| !done)
            && (0..tasks.len()).all(|other| other == item || tasks[other].1);
        if item == tasks.len() {
            self.tick().map(Released::Checked)
        } else if completes && due.notice.checkbox.is_some() {
            self.finish(Some(item)).map(Released::Checked)
        } else {
            Some(Released::Toggled(due, item))
        }
    }

    pub(super) fn tick(&mut self) -> Option<Due> {
        self.finish(None)
    }

    fn finish(&mut self, task: Option<usize>) -> Option<Due> {
        let due = self.shown.take_if(|due| due.notice.checkbox.is_some())?;
        self.press = Press::default();
        let mut after = due.clone();
        if task.is_some() {
            for (_, done) in &mut after.notice.tasks {
                *done = true;
            }
        }
        self.ticked = Some(Ticked {
            before: due.clone(),
            after,
            task,
        });
        Some(due)
    }

    pub(super) fn update(&mut self, due: &[Due], present: bool, celebrating: bool) -> bool {
        if (!present || !celebrating) && self.ticked.take().is_some() {
            self.press = Press::default();
        }
        let previous = self.shown.take();
        let known = mem::replace(&mut self.due, due.to_vec());
        if present && self.ticked.is_none() {
            let fresh = |urgency: Urgency| {
                due.iter().find(|candidate| {
                    candidate.notice.urgency == urgency
                        && !known.iter().any(|seen| seen.is(candidate))
                })
            };
            let kept = previous
                .as_ref()
                .and_then(|shown| due.iter().find(|candidate| candidate.is(shown)));
            let pressing = due
                .iter()
                .find(|candidate| candidate.notice.urgency == Urgency::Pressing);
            self.shown = fresh(Urgency::Asked)
                .or_else(|| fresh(Urgency::Pressing))
                .or_else(|| {
                    kept.filter(|kept| kept.notice.urgency != Urgency::Normal || pressing.is_none())
                })
                .or(pressing)
                .or(due.first())
                .cloned();
        }
        let same = match (&previous, &self.shown) {
            (Some(previous), Some(shown)) => previous.is(shown),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.press = Press::default();
        }
        self.shown.is_some() && !same
    }

    pub(super) fn content(&self) -> Option<Content<'_>> {
        let (due, checked) = match (&self.ticked, &self.shown) {
            (Some(ticked), _) => (&ticked.after, true),
            (None, shown) => (shown.as_ref()?, false),
        };
        let checkbox = due.notice.checkbox.as_deref();
        Some(Content::Notice {
            text: &due.notice.text,
            tasks: &due.notice.tasks,
            checkbox: checkbox.map(|label| (label, checked)),
            buttons: &due.notice.buttons,
            press: self.press,
        })
    }
}

impl Ticked {
    fn unticks_with(&self, item: usize) -> bool {
        item == self.after.notice.tasks.len() || Some(item) == self.task
    }
}

fn boxes(notice: &Noticed) -> usize {
    notice.tasks.len() + usize::from(notice.checkbox.is_some())
}
