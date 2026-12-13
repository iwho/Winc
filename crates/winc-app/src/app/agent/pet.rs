use super::*;

pub(crate) const SIZE: f32 = 44.0;
pub(crate) const FIELD_GAP: f32 = 6.0;
pub(crate) const FRAMES_PER_POSE: usize = 6;
pub(crate) const POSE_COUNT: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Pose {
    #[default]
    Idle,
    Thinking,
    Working,
    Waiting,
    Success,
    Error,
    Sleeping,
    Waking,
}

impl Pose {
    fn frame_times(self) -> [u64; FRAMES_PER_POSE] {
        match self {
            Self::Idle => [6000, 500, 45, 65, 45, 45],
            Self::Thinking => [320, 180, 160, 160, 250, 240],
            Self::Working => [160, 75, 45, 160, 75, 45],
            Self::Waiting => [450, 150, 160, 280, 240, 170],
            Self::Success => [90, 95, 180, 140, 150, 185],
            Self::Error => [150, 160, 170, 180, 140, 180],
            Self::Sleeping => [180, 210, 250, 350, 400, 610],
            Self::Waking => [120, 100, 90, 100, 100, 90],
        }
    }

    fn frame(self, index: usize) -> usize {
        self as usize * FRAMES_PER_POSE + index
    }
}

#[derive(Default)]
pub(crate) struct Pet {
    offset: Option<(f32, f32)>,
    pub(crate) rect: Rect,
    dock: Rect,
    observed: Pose,
    pose: Pose,
    started: Option<Instant>,
    rest_since: Option<Instant>,
    pub(crate) frame: usize,
}

impl Pet {
    pub(crate) fn place(&mut self, body: Rect, send: Rect) {
        self.dock = Self::clamped_rect(body, send.right() - body.x - SIZE, send.y - body.y - SIZE);
        self.rect = self
            .offset
            .map_or(self.dock, |(x, y)| Self::clamped_rect(body, x, y));
    }

    fn clamped_rect(body: Rect, x: f32, y: f32) -> Rect {
        Rect::new(
            body.x + x.round().clamp(0.0, (body.w - SIZE).max(0.0)),
            body.y + y.round().clamp(0.0, (body.h - SIZE).max(0.0)),
            SIZE,
            SIZE,
        )
    }

    pub(crate) fn hide(&mut self) {
        self.rect = Rect::default();
        self.started = None;
        self.rest_since = None;
    }

    fn move_to(&mut self, body: Rect, x: f32, y: f32) {
        self.rect = Self::clamped_rect(body, x - body.x, y - body.y);
        self.offset = Some((self.rect.x - body.x, self.rect.y - body.y));
    }

    fn wake(&mut self, now: Instant) {
        if self.rest_since.is_some() {
            self.rest_since = Some(now);
        }
        if self.pose == Pose::Sleeping {
            self.pose = Pose::Waking;
            self.started = Some(now);
        }
    }

    pub(crate) fn update(
        &mut self,
        activity: Pose,
        now: Instant,
        animated: bool,
    ) -> Option<Instant> {
        let terminal = matches!(activity, Pose::Success | Pose::Error);
        let resting = terminal || activity == Pose::Idle;
        if self.started.is_none() || activity != self.observed {
            self.observed = activity;
            self.pose = activity;
            self.started = Some(now);
            self.rest_since = resting.then_some(now);
        }

        // Keep the approval indicator steady for as long as the request is pending.
        if activity == Pose::Waiting {
            self.frame = Pose::Waiting.frame(3);
            return None;
        }

        if !animated {
            self.frame = activity.frame(match activity {
                Pose::Success => 3,
                Pose::Error => FRAMES_PER_POSE - 1,
                _ => 0,
            });
            return None;
        }

        let sleep_at = self.rest_since.map(|at| at + Duration::from_secs(60));
        let mut start = self.started.unwrap_or(now);
        if let Some(at) = sleep_at
            && now >= at
            && self.pose != Pose::Sleeping
        {
            self.pose = Pose::Sleeping;
            self.started = Some(at);
            start = at;
        }
        if matches!(self.pose, Pose::Success | Pose::Error | Pose::Waking) {
            let end = start + Duration::from_millis(self.pose.frame_times().iter().sum());
            if now >= end {
                self.pose = Pose::Idle;
                self.started = Some(end);
                start = end;
            }
        }
        let times = self.pose.frame_times();
        let cycle = Duration::from_millis(times.iter().sum());
        let elapsed = now.saturating_duration_since(start);
        // Once asleep, hold the last pose instead of cycling through falling asleep.
        if self.pose == Pose::Sleeping && elapsed >= cycle {
            self.frame = Pose::Sleeping.frame(FRAMES_PER_POSE - 1);
            return None;
        }
        let phase = Duration::from_millis((elapsed.as_millis() % cycle.as_millis()) as u64);
        let mut end = Duration::ZERO;
        for (index, time) in times.into_iter().enumerate() {
            end += Duration::from_millis(time);
            if phase < end {
                self.frame = self.pose.frame(index);
                let next = now + end - phase;
                return Some(
                    sleep_at
                        .filter(|at| *at > now)
                        .map_or(next, |at| at.min(next)),
                );
            }
        }
        unreachable!("phase stays inside the animation cycle")
    }
}

impl Panel {
    pub(crate) fn pet_activity(&self) -> Pose {
        if self.approval().is_some() || self.elicitation().is_some() {
            Pose::Waiting
        } else if self.thinking() {
            Pose::Thinking
        } else if self.busy() {
            Pose::Working
        } else {
            match self.current().and_then(|session| session.status) {
                Some(TurnStatus::Completed) => Pose::Success,
                Some(TurnStatus::Failed | TurnStatus::Interrupted) => Pose::Error,
                _ => Pose::Idle,
            }
        }
    }
}

impl App {
    pub(crate) fn agent_pet_enabled(&self) -> bool {
        self.config.agent_show_pet.unwrap_or(true)
    }

    pub(in crate::app) fn drag_agent_pet(&mut self, x: f32, y: f32, grab: (f32, f32)) {
        let bounds = self.agent_split_rects().map_or_else(
            || self.agent_rects().body,
            |(left, _, right)| {
                if self.agent_split.focus_right {
                    right
                } else {
                    left
                }
            },
        );
        if self.agent_pet_enabled() && bounds.w >= SIZE && bounds.h >= SIZE {
            let slop = self.repeat_slop();
            if self
                .pointer
                .last_click
                .is_some_and(|click| (click.x - x).abs() >= slop || (click.y - y).abs() >= slop)
            {
                self.pointer.last_click = None;
            }
            self.agent_pet.move_to(bounds, x - grab.0, y - grab.1);
            self.request_redraw();
        }
    }

    pub(in crate::app) fn release_agent_pet(&mut self) {
        let pet = &mut self.agent_pet;
        if pet.rect.w > 0.0 && (pet.rect.x - pet.dock.x).hypot(pet.rect.y - pet.dock.y) <= 6.0 {
            pet.offset = None;
            pet.rect = pet.dock;
            self.request_redraw();
        }
    }

    pub(in crate::app) fn agent_pet_timer(&mut self, now: Instant) -> Option<Instant> {
        if !self.agent_pet_enabled() {
            self.agent_pet.hide();
            return None;
        }
        let Some(panel) = self.agent.as_ref().filter(|panel| panel.shown) else {
            self.agent_pet.hide();
            return None;
        };
        if self.agent_pet.rect.w == 0.0 {
            return None;
        }
        let activity = panel.pet_activity();
        let animated = self.animations_on();
        let previous = self.agent_pet.frame;
        let next = self.agent_pet.update(activity, now, animated);
        if self.agent_pet.frame != previous {
            self.request_redraw();
        }
        next
    }

    pub(in crate::app) fn press_agent_pet(&mut self, x: f32, y: f32) {
        let rect = self.agent_pet.rect;
        self.agent_pet.wake(Instant::now());
        if self.click_count(x, y) == 2 {
            self.pointer.last_click = None;
            if !self.agent_split.open || self.agent_split.focus_right {
                self.toggle_agent_split();
            }
        } else {
            self.pointer.drag = Drag::AgentPet((x - rect.x, y - rect.y));
        }
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pet_keeps_waiting_indicator_steady_until_activity_changes() {
        let mut pet = Pet::default();
        let now = Instant::now();
        assert_eq!(pet.update(Pose::Waiting, now, true), None);
        let later = now + Duration::from_secs(90);
        assert_eq!(pet.update(Pose::Waiting, later, true), None);
        assert_eq!(pet.frame, Pose::Waiting.frame(3));
        assert!(pet.update(Pose::Working, later, true).is_some());
        assert_eq!(pet.frame, Pose::Working.frame(0));
    }

    #[test]
    fn pet_holds_sleep_pose_and_plays_wake_once() {
        let mut pet = Pet::default();
        let now = Instant::now();
        assert_eq!(
            pet.update(Pose::Idle, now, true),
            Some(now + Duration::from_millis(6000))
        );
        let asleep = now + Duration::from_secs(62);
        assert_eq!(pet.update(Pose::Idle, asleep, true), None);
        assert_eq!(pet.frame, Pose::Sleeping.frame(FRAMES_PER_POSE - 1));
        pet.wake(asleep);
        pet.update(Pose::Idle, asleep, true);
        assert_eq!(pet.frame, Pose::Waking.frame(0));
        pet.update(Pose::Idle, asleep + Duration::from_secs(1), true);
        assert_eq!(pet.frame, Pose::Idle.frame(0));
    }
}
