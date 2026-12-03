//! The event index for script triggers (docs/design/scripting.md, "How events are found" and
//! "Determinism"): which enabled triggers watch which box, prop, channel or timer; which players
//! each box trigger last told they were inside; and the queue of events waiting to be called,
//! with their depth, caps and order.
//!
//! Pure: it takes positions, ids and script ticks as arguments, reads no world and runs no Lua.
//! The world feeds it facts (entities changed, players' checked positions, uses, prop states,
//! channel sends) and drains it once a tick. Nothing here calls a script.
//!
//! `now` is the script tick: one per `Event::Tick`, every 100 ms (lib.rs), so a timer's
//! `every_s` is `every_s * TICKS_PER_SECOND` ticks.

// Nothing in the server calls this module yet: B10b1 wires it into world.rs. Until then only the
// tests use it, so the items are dead outside the tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use vox_core::entity::EntityId;
use vox_core::trigger::{On, Trigger, Watch};

/// Script ticks per second (one per 100 ms `Event::Tick`).
pub const TICKS_PER_SECOND: u64 = 10;
/// Deepest an event chain may go. An event raised past it is dropped and counts as a failure of
/// the trigger that raised it (scripting.md, Budgets: event chain depth 4).
pub const MAX_DEPTH: u8 = 4;
/// Most events one trigger may have waiting (scripting.md: 8 per trigger). `enter` and `leave`
/// are exempt: the inside-set is their queue.
pub const MAX_PENDING_PER_TRIGGER: usize = 8;
/// Most events waiting in the world (scripting.md: 256). `enter` and `leave` are exempt.
pub const MAX_PENDING: usize = 256;
/// Most events called in one tick (scripting.md: 32 calls per tick); the rest wait in the queue.
pub const MAX_CALLS_PER_TICK: usize = 32;
/// Failures of one trigger that switch it off, when that many fall in [`FAILURE_WINDOW`] ticks
/// (scripting.md, Failure and switch-off: 5 in 600 script ticks, 60 s).
pub const MAX_FAILURES: usize = 5;
/// The ticks a failure window spans: the fifth failure must come within this many of the first.
pub const FAILURE_WINDOW: u64 = 600;
/// The script ticks the hog rule looks back over (`hogged`; scripting.md, Failure and switch-off).
pub const HOG_WINDOW: usize = 50;
/// How many of the last `HOG_WINDOW` ticks must have run out of their budget before the trigger that
/// used the most time in them is switched off as too slow. A count, not a streak: a script quick on
/// one tick in fifty would otherwise never be hogging.
pub const HOG_OUT: usize = 40;
/// The strikes an owner may have before its trigger is switched off as too slow (`Strikes`).
pub const SLOW_STRIKES: u32 = 3;
/// Script ticks per forgiven strike: 36,000, an hour at `TICKS_PER_SECOND`, so a pack cannot pace its
/// stalls to stay under three strikes (each owner gets about one 20-200 ms stall an hour at most).
pub const STRIKE_DECAY_TICKS: u64 = 36_000;

/// An owner's strikes for calls that ran badly past their tick's deadline (scripting.md, Budgets:
/// "too slow"). The count is brought up to date at each use: one strike is forgiven per
/// `STRIKE_DECAY_TICKS` since it was last brought up to date, so strikes that are rare never add up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Strikes {
    pub(crate) count: u32,
    // the script tick the count was last brought up to date
    pub(crate) at: u64,
}

impl Strikes {
    /// The strikes at `now`, with the forgiveness due since they were last brought up to date.
    pub(crate) fn settled(self, now: u64) -> Strikes {
        if self.count == 0 {
            return Strikes { count: 0, at: now };
        }
        let due = now.saturating_sub(self.at) / STRIKE_DECAY_TICKS;
        if due >= u64::from(self.count) {
            return Strikes { count: 0, at: now };
        }
        // due is below count, which is a u32, so the conversion cannot fail
        let count = self.count - u32::try_from(due).unwrap_or(u32::MAX);
        Strikes { count, at: self.at + due * STRIKE_DECAY_TICKS }
    }

    /// Adds a strike at `now` and returns the count then, after the forgiveness due.
    pub(crate) fn strike(&mut self, now: u64) -> u32 {
        *self = self.settled(now);
        self.count = self.count.saturating_add(1);
        self.count
    }
}

/// What a trigger is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fire {
    /// a player's checked position moved into the box
    Enter,
    /// a player's checked position moved out of the box, or the player left
    Leave,
    /// a player used the prop
    Use,
    /// the prop's state changed from `from` to `to`
    State { from: u8, to: u8 },
    /// a `vox.channel.send` on the watch's channel, with its state
    Signal { state: i64 },
    /// a timer's period passed
    Tick,
}

/// One event waiting to be called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    /// the trigger to call (its entity id)
    pub trigger: EntityId,
    /// the enqueue sequence number: the second part of the order, and part of the script's
    /// random seed (scripting.md, Determinism)
    pub seq: u64,
    /// 0 for a fact; one deeper than the call that raised it for an action
    pub depth: u8,
    /// the player the event is about, if any
    pub player: Option<u32>,
    pub fire: Fire,
    /// the first tick it may be called: a fact's own tick, an action's the tick after
    ready_at: u64,
}

impl Event {
    /// `enter` and `leave` are never dropped and need no queue slot.
    fn exempt(&self) -> bool {
        matches!(self.fire, Fire::Enter | Fire::Leave)
    }
}

/// Where an event comes from: a fact the world saw (a player's use, an edit, a player's
/// position), or an action a script call applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// a player or an editor did it: depth 0, called in the tick it was seen
    Fact,
    /// the call of `raiser` at `depth` applied it; the event is one deeper and waits a tick
    Call { raiser: EntityId, depth: u8 },
}

/// An enabled trigger as the index holds it.
#[derive(Clone, Debug, PartialEq)]
struct Armed {
    watch: Watch,
    on: Vec<On>,
}

/// A timer's schedule: the period in ticks, and the tick it next fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timer {
    period: u64,
    due: u64,
}

/// The index of enabled triggers and everything queued for them.
#[derive(Debug, Default)]
pub(crate) struct Index {
    /// every enabled trigger by id
    armed: BTreeMap<EntityId, Armed>,
    /// the boxes (lo and hi corners, inclusive)
    boxes: BTreeMap<EntityId, ([i32; 3], [i32; 3])>,
    /// the triggers watching each prop
    by_prop: BTreeMap<EntityId, BTreeSet<EntityId>>,
    /// the triggers listening on each channel
    by_channel: BTreeMap<u16, BTreeSet<EntityId>>,
    timers: BTreeMap<EntityId, Timer>,
    /// the (box trigger, player) pairs the player was last told are inside. Told-state is kept
    /// whatever the trigger's `on` is, so a later `enter` or `leave` is raised from the truth.
    inside: BTreeSet<(EntityId, u32)>,
    /// events waiting to be called
    queue: Vec<Event>,
    next_seq: u64,
    /// events raised past [`MAX_DEPTH`], counted against the trigger that raised them. A count per
    /// trigger rather than a list, so it stays the size of the triggers however many a tick raises.
    failures: BTreeMap<EntityId, u32>,
    /// events refused by a cap since the last `take_dropped`
    dropped: u64,
    /// the script ticks of each trigger's last failures, oldest first: at most [`MAX_FAILURES`]
    recent: BTreeMap<EntityId, VecDeque<u64>>,
    /// the last `HOG_WINDOW` ticks: whether the budget ran out in each, and the time each trigger's
    /// calls took in it
    hog: VecDeque<(bool, Vec<(EntityId, Duration)>)>,
}

impl Index {
    /// Trigger `id` was added, replaced (`Some`) or removed (`None`). Only an enabled trigger is
    /// indexed. Its queued events and told-state are dropped, since they were raised for what it
    /// was, unless it stays an enabled box. Then its told-state stays (so an edited box does not
    /// tell its players `enter` again) and so do its queued `enter` and `leave`, which the pairs
    /// were already told; the new `on` filters them.
    pub fn set_trigger(&mut self, now: u64, id: EntityId, t: Option<&Trigger>) {
        let still_box = matches!(t, Some(t) if t.enabled && matches!(t.watch, Watch::Box { .. }));
        if !still_box {
            self.inside.retain(|(trigger, _)| *trigger != id);
            self.queue.retain(|e| e.trigger != id);
        }
        self.unindex(id);
        if let Some(t) = t.filter(|t| t.enabled) {
            self.index(now, id, t);
        }
        if still_box {
            // A box queues only enter and leave, so anything else of this trigger's is left over
            // from a watch it no longer has.
            let armed = &self.armed;
            self.queue.retain(|e| {
                e.trigger != id
                    || (e.exempt()
                        && armed
                            .get(&id)
                            .is_some_and(|a| a.on.contains(&on_of(&e.fire))))
            });
        }
    }

    /// Binds virtual trigger `id` to watch `prop` on `on`, or unbinds it (`None`). A pack trigger's
    /// binding is a prop watch only (content-packs.md, l): no box, no timer, no enable state. Its
    /// queued events go with it, since they were raised for a prop it may no longer have.
    pub fn set_prop_watch(&mut self, id: EntityId, watch: Option<(EntityId, Vec<On>)>) {
        self.queue.retain(|e| e.trigger != id);
        self.unindex(id);
        if let Some((prop, on)) = watch {
            self.by_prop.entry(prop).or_default().insert(id);
            self.armed.insert(id, Armed { watch: Watch::Prop { prop }, on });
        }
    }

    /// Takes the index entries of trigger `id` out of every watch map.
    fn unindex(&mut self, id: EntityId) {
        if let Some(armed) = self.armed.remove(&id) {
            match armed.watch {
                Watch::Prop { prop } => remove_from(&mut self.by_prop, &prop, id),
                Watch::Channel { channel } => remove_from(&mut self.by_channel, &channel, id),
                Watch::Box { .. } | Watch::Timer { .. } => {}
            }
        }
        self.boxes.remove(&id);
        self.timers.remove(&id);
    }

    fn index(&mut self, now: u64, id: EntityId, t: &Trigger) {
        match &t.watch {
            Watch::Box { min, max } => {
                self.boxes.insert(id, (*min, *max));
            }
            Watch::Prop { prop } => {
                self.by_prop.entry(*prop).or_default().insert(id);
            }
            Watch::Channel { channel } => {
                self.by_channel.entry(*channel).or_default().insert(id);
            }
            Watch::Timer { every_s } => {
                // a first fire one period after the trigger is enabled (scripting.md). A period
                // of zero is refused by validation; `max(1)` keeps an unvalidated one from
                // firing on every tick.
                let period = u64::from(*every_s).max(1) * TICKS_PER_SECOND;
                self.timers.insert(
                    id,
                    Timer {
                        period,
                        due: now.saturating_add(period),
                    },
                );
            }
        }
        self.armed.insert(
            id,
            Armed {
                watch: t.watch.clone(),
                on: t.on.clone(),
            },
        );
    }

    /// Whether trigger `id` is enabled and listens for `on`.
    fn wants(&self, id: EntityId, on: On) -> bool {
        self.armed.get(&id).is_some_and(|a| a.on.contains(&on))
    }

    /// The triggers in `set` that listen for `on`, in id order.
    fn listening(&self, set: Option<&BTreeSet<EntityId>>, on: On) -> Vec<EntityId> {
        set.into_iter()
            .flatten()
            .copied()
            .filter(|id| self.wants(*id, on))
            .collect()
    }

    /// Checks every box trigger against every player's checked position, and raises `enter` and
    /// `leave` where a player's inside-ness differs from what the pair was last told (scripting.md,
    /// step 2). `players` is every joined player with its position, `None` before one is known
    /// (outside). A player not in `players` has left, so anyone told inside leaves.
    ///
    /// Each pair is compared once per call. A player who steps in and out between two calls is not
    /// told anything. A pair whose `enter` or `leave` is still waiting has that one taken back when
    /// it changes again, so at most one waits per pair and the queue stays bounded.
    pub fn scan_boxes(&mut self, now: u64, players: &[(u32, Option<[f32; 3]>)]) {
        let joined: BTreeMap<u32, Option<[f32; 3]>> = players.iter().copied().collect();
        let mut changes: Vec<(EntityId, u32, bool)> = Vec::new();
        for (&id, &(min, max)) in &self.boxes {
            for (&player, &at) in &joined {
                let inside = at.is_some_and(|at| in_box(at, min, max));
                if inside != self.inside.contains(&(id, player)) {
                    changes.push((id, player, inside));
                }
            }
        }
        for &(id, player) in &self.inside {
            if self.boxes.contains_key(&id) && !joined.contains_key(&player) {
                changes.push((id, player, false));
            }
        }
        for (id, player, inside) in changes {
            if inside {
                self.inside.insert((id, player));
            } else {
                self.inside.remove(&(id, player));
            }
            // The queued enter or leave made the pair's told-state the opposite of this change, so
            // the two cancel: the pair is told nothing, and a flip in and out before a call delivers
            // nothing.
            let pending = self
                .queue
                .iter()
                .position(|e| e.exempt() && e.trigger == id && e.player == Some(player));
            match pending {
                Some(at) => {
                    self.queue.remove(at);
                }
                None => {
                    let (fire, on) = if inside {
                        (Fire::Enter, On::Enter)
                    } else {
                        (Fire::Leave, On::Leave)
                    };
                    if self.wants(id, on) {
                        self.push(id, fire, Some(player), 0, now);
                    }
                }
            }
        }
    }

    /// A player used a prop (`ToServer::Use`): a fact, so depth 0.
    pub fn use_prop(&mut self, now: u64, prop: EntityId, player: u32) {
        for id in self.listening(self.by_prop.get(&prop), On::Use) {
            self.push(id, Fire::Use, Some(player), 0, now);
        }
    }

    /// A prop's state changed from `from` to `to`, for whatever cause. No change is no event.
    pub fn prop_state(&mut self, now: u64, prop: EntityId, from: u8, to: u8, cause: Cause) {
        if from == to {
            return;
        }
        // Listeners first: a raise nobody hears is not a failure of the raiser.
        let ids = self.listening(self.by_prop.get(&prop), On::State);
        if ids.is_empty() {
            return;
        }
        let Some((depth, ready)) = self.raised(cause, now) else {
            return;
        };
        for id in ids {
            self.push(id, Fire::State { from, to }, None, depth, ready);
        }
    }

    /// `vox.channel.send` on `channel` with `state`: every trigger listening on that channel.
    pub fn signal(&mut self, now: u64, channel: u16, state: i64, cause: Cause) {
        // Listeners first, as for `prop_state`.
        let ids = self.listening(self.by_channel.get(&channel), On::Signal);
        if ids.is_empty() {
            return;
        }
        let Some((depth, ready)) = self.raised(cause, now) else {
            return;
        };
        for id in ids {
            self.push(id, Fire::Signal { state }, None, depth, ready);
        }
    }

    /// Raises each timer whose period has passed, and schedules its next fire one period on. A
    /// timer that missed several periods fires once, not once per period. Called once per script
    /// tick, before the box scan (scripting.md, step 1).
    pub fn advance(&mut self, now: u64) {
        let due: Vec<EntityId> = self
            .timers
            .iter()
            .filter(|(_, t)| t.due <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let Some(timer) = self.timers.get_mut(&id) else {
                continue;
            };
            timer.due = now.saturating_add(timer.period);
            if self.wants(id, On::Tick) {
                self.push(id, Fire::Tick, None, 0, now);
            }
        }
    }

    /// The events to call this tick, in the design's order: by trigger id, then enqueue sequence
    /// (scripting.md, Determinism). Only events whose tick has come are taken, and at most
    /// [`MAX_CALLS_PER_TICK`]; the rest stay queued for a later tick.
    pub fn drain(&mut self, now: u64) -> Vec<Event> {
        let mut ready: Vec<(EntityId, u64)> = self
            .queue
            .iter()
            .filter(|e| e.ready_at <= now)
            .map(|e| (e.trigger, e.seq))
            .collect();
        ready.sort();
        ready.truncate(MAX_CALLS_PER_TICK);
        let taken: BTreeSet<u64> = ready.iter().map(|(_, seq)| *seq).collect();
        let mut out = Vec::with_capacity(taken.len());
        let mut kept = Vec::with_capacity(self.queue.len().saturating_sub(taken.len()));
        for e in self.queue.drain(..) {
            if taken.contains(&e.seq) {
                out.push(e)
            } else {
                kept.push(e)
            }
        }
        self.queue = kept;
        out.sort_by_key(|e| (e.trigger, e.seq));
        out
    }

    /// The players the queued events are about. The world keeps a departed player's name while one
    /// of these is still waiting, so their `leave` can be called after they have gone.
    pub fn queued_players(&self) -> BTreeSet<u32> {
        self.queue.iter().filter_map(|e| e.player).collect()
    }

    /// The triggers whose raised events went past [`MAX_DEPTH`] since the last call, with how many
    /// each. The caller counts each as a failure of that trigger.
    pub fn take_failures(&mut self) -> Vec<(EntityId, u32)> {
        std::mem::take(&mut self.failures).into_iter().collect()
    }

    /// Records a failure of trigger `id` at script tick `now`. True when it is the
    /// [`MAX_FAILURES`]th within [`FAILURE_WINDOW`] ticks, so the caller switches it off. Only the
    /// last [`MAX_FAILURES`] are kept.
    pub fn record_failure(&mut self, now: u64, id: EntityId) -> bool {
        let q = self.recent.entry(id).or_default();
        q.push_back(now);
        while q.len() > MAX_FAILURES {
            q.pop_front();
        }
        q.len() == MAX_FAILURES
            && q.front()
                .is_some_and(|first| now.saturating_sub(*first) < FAILURE_WINDOW)
    }

    /// Starts trigger `id`'s failure window again: an editor enabled it, or it was removed.
    pub fn forget_failures(&mut self, id: EntityId) {
        self.recent.remove(&id);
    }

    /// One script tick's budget: `out_of_time` when the tick's budget ran out, and `spent` the time
    /// each trigger's calls took. Returns the trigger to switch off once [`HOG_OUT`] of the last
    /// [`HOG_WINDOW`] ticks ran out: the one that used the most time in the window. Then the window
    /// starts again.
    pub fn hogged(
        &mut self,
        out_of_time: bool,
        spent: &[(EntityId, Duration)],
    ) -> Option<EntityId> {
        self.hog.push_back((out_of_time, spent.to_vec()));
        if self.hog.len() > HOG_WINDOW {
            self.hog.pop_front();
        }
        if self.hog.len() < HOG_WINDOW || self.hog.iter().filter(|(out, _)| *out).count() < HOG_OUT {
            return None;
        }
        let mut time: BTreeMap<EntityId, Duration> = BTreeMap::new();
        for (_, spent) in self.hog.drain(..) {
            for (id, d) in spent {
                *time.entry(id).or_default() += d;
            }
        }
        let mut worst: Option<(EntityId, Duration)> = None;
        for (id, d) in time {
            if worst.is_none_or(|(_, w)| d > w) {
                worst = Some((id, d));
            }
        }
        worst.map(|(id, _)| id)
    }

    /// How many events a cap refused since the last call. The caller logs one line a minute.
    pub fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }

    /// The depth and first tick of an event raised by `cause` at tick `now`, or `None` when it
    /// is past [`MAX_DEPTH`] (then the raiser is recorded as failed, once per raise).
    fn raised(&mut self, cause: Cause, now: u64) -> Option<(u8, u64)> {
        match cause {
            Cause::Fact => Some((0, now)),
            Cause::Call { raiser, depth } => {
                let deeper = depth.saturating_add(1);
                if deeper > MAX_DEPTH {
                    let n = self.failures.entry(raiser).or_insert(0);
                    *n = n.saturating_add(1);
                    None
                } else {
                    Some((deeper, now.saturating_add(1)))
                }
            }
        }
    }

    /// Queues an event for trigger `id`, unless a cap refuses it (then it is counted as dropped).
    fn push(&mut self, id: EntityId, fire: Fire, player: Option<u32>, depth: u8, ready_at: u64) {
        let event = Event {
            trigger: id,
            seq: self.next_seq,
            depth,
            player,
            fire,
            ready_at,
        };
        if !event.exempt() {
            let mine = self
                .queue
                .iter()
                .filter(|e| !e.exempt() && e.trigger == id)
                .count();
            let all = self.queue.iter().filter(|e| !e.exempt()).count();
            if mine >= MAX_PENDING_PER_TRIGGER || all >= MAX_PENDING {
                self.dropped += 1;
                return;
            }
        }
        self.next_seq += 1;
        self.queue.push(event);
    }
}

/// The `on` that asks for an event of this kind.
fn on_of(fire: &Fire) -> On {
    match fire {
        Fire::Enter => On::Enter,
        Fire::Leave => On::Leave,
        Fire::Use => On::Use,
        Fire::State { .. } => On::State,
        Fire::Signal { .. } => On::Signal,
        Fire::Tick => On::Tick,
    }
}

/// Removes `id` from the set under `key`, and the set itself once it is empty.
fn remove_from<K: Ord + Copy>(map: &mut BTreeMap<K, BTreeSet<EntityId>>, key: &K, id: EntityId) {
    if let Some(set) = map.get_mut(key) {
        set.remove(&id);
        if set.is_empty() {
            map.remove(key);
        }
    }
}

/// Whether the block at `at` is inside `min..=max` on every axis (scripting.md: `min <=
/// floor(at) <= max`). A point that is not finite is outside: `NaN as i32` is 0, which is not a
/// place to be inside.
fn in_box(at: [f32; 3], min: [i32; 3], max: [i32; 3]) -> bool {
    (0..3).all(|i| at[i].is_finite() && (min[i]..=max[i]).contains(&(at[i].floor() as i32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trig(watch: Watch, on: Vec<On>) -> Trigger {
        Trigger {
            name: "t".into(),
            watch,
            on,
            script: [0; 16],
            func: "f".into(),
            params: "{}".into(),
            owner: None,
            enabled: true,
            off: None,
        }
    }

    /// The events as (trigger, what, player), for comparing a drain.
    fn fires(evs: &[Event]) -> Vec<(EntityId, Fire, Option<u32>)> {
        evs.iter()
            .map(|e| (e.trigger, e.fire.clone(), e.player))
            .collect()
    }

    fn unit_box(index: &mut Index, id: EntityId) {
        index.set_trigger(
            0,
            id,
            Some(&trig(
                Watch::Box {
                    min: [0; 3],
                    max: [1; 3],
                },
                vec![On::Enter, On::Leave],
            )),
        );
    }

    #[test]
    fn triggers_enter_and_leave_from_positions() {
        let id = EntityId(3);
        let mut ix = Index::default();
        unit_box(&mut ix, id);
        // the box is cells 0 to 1 on each axis: 0.0 and 1.99 are in, 2.0 and -0.01 are out
        ix.scan_boxes(
            0,
            &[
                (1, Some([0.5, 0.5, 0.5])),
                (2, Some([5.0, 0.0, 0.0])),
                (3, None),
            ],
        );
        assert_eq!(fires(&ix.drain(0)), vec![(id, Fire::Enter, Some(1))]);
        ix.scan_boxes(
            1,
            &[(1, Some([1.99, 0.0, 0.0])), (2, Some([-0.01, 0.0, 0.0]))],
        );
        assert!(ix.drain(1).is_empty(), "still inside is no event");
        ix.scan_boxes(2, &[(1, Some([2.0, 0.0, 0.0])), (2, Some([0.0, 0.0, 0.0]))]);
        assert_eq!(
            fires(&ix.drain(2)),
            vec![(id, Fire::Leave, Some(1)), (id, Fire::Enter, Some(2))]
        );
        // a player not listed has left; a listed one with no position is outside
        ix.scan_boxes(3, &[(2, None)]);
        assert_eq!(fires(&ix.drain(3)), vec![(id, Fire::Leave, Some(2))]);
        // a NaN position is outside, not cell 0
        ix.scan_boxes(4, &[(4, Some([f32::NAN, 0.0, 0.0]))]);
        assert!(ix.drain(4).is_empty());
    }

    #[test]
    fn triggers_flip_twice_delivers_nothing() {
        let id = EntityId(1);
        let mut ix = Index::default();
        unit_box(&mut ix, id);
        // outside at both scans: nothing to tell
        ix.scan_boxes(0, &[(7, Some([9.0, 0.0, 0.0]))]);
        ix.scan_boxes(1, &[(7, Some([9.0, 0.0, 0.0]))]);
        assert!(ix.drain(1).is_empty());
        // in, then out again before the enter is called: the enter is taken back, so the queue
        // holds nothing
        ix.scan_boxes(2, &[(7, Some([0.0, 0.0, 0.0]))]);
        assert_eq!(ix.queue.len(), 1, "the enter is queued");
        ix.scan_boxes(3, &[(7, Some([9.0, 0.0, 0.0]))]);
        assert!(ix.queue.is_empty(), "the flip back cancels it");
        // in, out, in between two calls: one enter waits, and nothing else
        ix.scan_boxes(4, &[(7, Some([0.0, 0.0, 0.0]))]);
        ix.scan_boxes(5, &[(7, Some([9.0, 0.0, 0.0]))]);
        ix.scan_boxes(6, &[(7, Some([1.0, 0.0, 0.0]))]);
        assert_eq!(ix.queue.len(), 1, "one enter waits, no second one");
        assert_eq!(ix.queue[0].fire, Fire::Enter);
        assert_eq!(fires(&ix.drain(6)), vec![(id, Fire::Enter, Some(7))]);
        // out once the enter was called is a leave; in again before it is called cancels it
        ix.scan_boxes(7, &[(7, Some([9.0, 0.0, 0.0]))]);
        ix.scan_boxes(8, &[(7, Some([0.0, 0.0, 0.0]))]);
        assert!(ix.drain(8).is_empty());
    }

    #[test]
    fn triggers_oscillation_keeps_one_pending_per_pair() {
        // 256 box triggers on one box, one player flipping in and out every tick for 1000 ticks,
        // and nothing drained: each pair holds at most one enter or leave
        let mut ix = Index::default();
        for id in 1..=256 {
            unit_box(&mut ix, EntityId(id));
        }
        for now in 0..1000u64 {
            let at = if now % 2 == 0 {
                [0.0, 0.0, 0.0]
            } else {
                [9.0, 0.0, 0.0]
            };
            ix.scan_boxes(now, &[(7, Some(at))]);
            assert!(
                ix.queue.len() <= 256,
                "tick {now}: {} queued",
                ix.queue.len()
            );
        }
        // tick 999 is outside, so every pair is back where it started and nothing waits
        assert!(ix.queue.is_empty());
        assert!(ix.inside.is_empty());
    }

    #[test]
    fn triggers_replace_keeps_queued_enter_and_leave() {
        let id = EntityId(3);
        let mut ix = Index::default();
        unit_box(&mut ix, id);
        ix.scan_boxes(0, &[(1, Some([0.0, 0.0, 0.0]))]);
        // an edit that stays a box keeps the enter the player was told
        unit_box(&mut ix, id);
        assert_eq!(fires(&ix.drain(0)), vec![(id, Fire::Enter, Some(1))]);
        ix.scan_boxes(1, &[(1, Some([9.0, 0.0, 0.0]))]);
        // and the leave that is still waiting
        unit_box(&mut ix, id);
        assert_eq!(fires(&ix.drain(1)), vec![(id, Fire::Leave, Some(1))]);
    }

    #[test]
    fn triggers_per_trigger_cap() {
        let id = EntityId(1);
        let mut ix = Index::default();
        ix.set_trigger(
            0,
            id,
            Some(&trig(Watch::Prop { prop: EntityId(9) }, vec![On::Use])),
        );
        for p in 0..9 {
            ix.use_prop(0, EntityId(9), p);
        }
        assert_eq!(ix.drain(0).len(), MAX_PENDING_PER_TRIGGER);
        assert_eq!(ix.take_dropped(), 1);
        // a second trigger on the same prop is not held back by the first's queue
        ix.set_trigger(
            0,
            EntityId(2),
            Some(&trig(Watch::Prop { prop: EntityId(9) }, vec![On::Use])),
        );
        ix.use_prop(1, EntityId(9), 3);
        assert_eq!(ix.drain(1).len(), 2);
    }

    #[test]
    fn triggers_global_cap_exempts_enter_and_leave() {
        let mut ix = Index::default();
        for i in 1..=40 {
            ix.set_trigger(
                0,
                EntityId(i),
                Some(&trig(Watch::Channel { channel: 1 }, vec![On::Signal])),
            );
        }
        for _ in 0..8 {
            ix.signal(0, 1, 0, Cause::Fact);
        }
        // 40 triggers x 8 would be 320; the world holds 256
        assert_eq!(ix.queue.len(), MAX_PENDING);
        assert_eq!(ix.take_dropped(), 320 - MAX_PENDING as u64);
        // enter and leave are not counted against it
        unit_box(&mut ix, EntityId(99));
        ix.scan_boxes(0, &[(1, Some([0.0, 0.0, 0.0])), (2, Some([0.0, 0.0, 0.0]))]);
        assert_eq!(ix.take_dropped(), 0);
        assert_eq!(
            ix.queue
                .iter()
                .filter(|e| e.trigger == EntityId(99))
                .count(),
            2
        );
    }

    #[test]
    fn triggers_depth_drop() {
        // trigger 5 sends on the channel it listens to: each call's send is one deeper
        let me = EntityId(5);
        let mut ix = Index::default();
        ix.set_trigger(
            0,
            me,
            Some(&trig(Watch::Channel { channel: 1 }, vec![On::Signal])),
        );
        ix.signal(0, 1, 0, Cause::Fact);
        let mut depths = Vec::new();
        for now in 0..10 {
            for e in ix.drain(now) {
                depths.push(e.depth);
                ix.signal(
                    now,
                    1,
                    0,
                    Cause::Call {
                        raiser: me,
                        depth: e.depth,
                    },
                );
            }
        }
        // depths 0 to 4 are called; the send from depth 4 would be 5 and is dropped as a failure
        assert_eq!(depths, vec![0, 1, 2, 3, 4]);
        assert_eq!(ix.take_failures(), vec![(me, 1)]);
        assert!(ix.take_failures().is_empty());
    }

    #[test]
    fn triggers_action_events_wait_a_tick() {
        let mut ix = Index::default();
        ix.set_trigger(
            0,
            EntityId(2),
            Some(&trig(Watch::Channel { channel: 1 }, vec![On::Signal])),
        );
        ix.signal(
            5,
            1,
            3,
            Cause::Call {
                raiser: EntityId(8),
                depth: 0,
            },
        );
        assert!(ix.drain(5).is_empty(), "not in the tick that raised it");
        let got = ix.drain(6);
        assert_eq!(
            fires(&got),
            vec![(EntityId(2), Fire::Signal { state: 3 }, None)]
        );
        assert_eq!(got[0].depth, 1);
    }

    #[test]
    fn triggers_timer_fires_every_n_ticks() {
        let id = EntityId(4);
        let mut ix = Index::default();
        // every 1 s: 10 ticks. Enabled at tick 0, so the first fire is at tick 10.
        ix.set_trigger(
            0,
            id,
            Some(&trig(Watch::Timer { every_s: 1 }, vec![On::Tick])),
        );
        let mut fired = Vec::new();
        for now in 0..=35 {
            ix.advance(now);
            for e in ix.drain(now) {
                assert_eq!(e.fire, Fire::Tick);
                fired.push(now);
            }
        }
        assert_eq!(fired, vec![10, 20, 30]);
        // a timer enabled at tick 36 with every 2 s (20 ticks) fires first at 56, one period on
        ix.set_trigger(
            36,
            EntityId(6),
            Some(&trig(Watch::Timer { every_s: 2 }, vec![On::Tick])),
        );
        let mut late = Vec::new();
        for now in 36..=60 {
            ix.advance(now);
            late.extend(
                ix.drain(now)
                    .into_iter()
                    .filter(|e| e.trigger == EntityId(6))
                    .map(|_| now),
            );
        }
        assert_eq!(late, vec![56]);
    }

    #[test]
    fn triggers_deterministic_order() {
        let mut ix = Index::default();
        for id in [9, 2, 5] {
            ix.set_trigger(
                0,
                EntityId(id),
                Some(&trig(Watch::Channel { channel: 1 }, vec![On::Signal])),
            );
        }
        // the sends are raised in the order 1, 2, 3; the call order is by trigger id, then sequence
        ix.signal(0, 1, 10, Cause::Fact);
        ix.signal(0, 1, 11, Cause::Fact);
        let got = ix.drain(0);
        let order: Vec<(u32, i64)> = got
            .iter()
            .map(|e| {
                (
                    e.trigger.0,
                    if let Fire::Signal { state } = e.fire {
                        state
                    } else {
                        -1
                    },
                )
            })
            .collect();
        assert_eq!(
            order,
            vec![(2, 10), (2, 11), (5, 10), (5, 11), (9, 10), (9, 11)]
        );
        // sequence numbers: 2 got 0 and 3, 5 got 1 and 4, 9 got 2 and 5
        let seqs: Vec<(u32, u64)> = got.iter().map(|e| (e.trigger.0, e.seq)).collect();
        assert_eq!(seqs, vec![(2, 0), (2, 3), (5, 1), (5, 4), (9, 2), (9, 5)]);
    }

    #[test]
    fn triggers_calls_per_tick_are_capped() {
        let mut ix = Index::default();
        for id in 1..=5 {
            ix.set_trigger(
                0,
                EntityId(id),
                Some(&trig(Watch::Channel { channel: 1 }, vec![On::Signal])),
            );
        }
        for _ in 0..7 {
            ix.signal(0, 1, 0, Cause::Fact);
        }
        // 35 events: 32 are called this tick, the other 3 wait
        assert_eq!(ix.drain(0).len(), MAX_CALLS_PER_TICK);
        assert_eq!(ix.drain(0).len(), 3);
        assert!(ix.drain(0).is_empty());
    }

    #[test]
    fn triggers_index_updates_on_entity_remove() {
        let id = EntityId(3);
        let mut ix = Index::default();
        unit_box(&mut ix, id);
        ix.scan_boxes(0, &[(1, Some([0.0, 0.0, 0.0]))]);
        assert_eq!(fires(&ix.drain(0)), vec![(id, Fire::Enter, Some(1))]);
        // a replace that keeps the box keeps who was told: no second enter
        unit_box(&mut ix, id);
        ix.scan_boxes(1, &[(1, Some([0.0, 0.0, 0.0]))]);
        assert!(ix.drain(1).is_empty());
        // removal drops the trigger's queued events and its index entries
        ix.scan_boxes(2, &[(1, Some([9.0, 0.0, 0.0]))]);
        assert_eq!(ix.queue.len(), 1, "the leave is queued");
        ix.set_trigger(2, id, None);
        assert!(ix.queue.is_empty());
        assert!(ix.boxes.is_empty() && ix.armed.is_empty() && ix.inside.is_empty());
        ix.scan_boxes(3, &[(1, Some([0.0, 0.0, 0.0]))]);
        assert!(ix.drain(3).is_empty(), "a removed box watches nothing");
        // a prop trigger removed is no longer reached by a use
        ix.set_trigger(
            3,
            EntityId(4),
            Some(&trig(Watch::Prop { prop: EntityId(8) }, vec![On::Use])),
        );
        ix.use_prop(3, EntityId(8), 1);
        assert_eq!(ix.drain(3).len(), 1);
        ix.set_trigger(3, EntityId(4), None);
        ix.use_prop(3, EntityId(8), 1);
        assert!(ix.drain(3).is_empty());
        assert!(
            !ix.by_prop.contains_key(&EntityId(8)),
            "an empty watch set is dropped"
        );
        // a disabled trigger is not indexed
        let off = Trigger {
            enabled: false,
            ..trig(Watch::Channel { channel: 2 }, vec![On::Signal])
        };
        ix.set_trigger(3, EntityId(5), Some(&off));
        ix.signal(3, 2, 0, Cause::Fact);
        assert!(ix.drain(3).is_empty());
    }

    #[test]
    fn triggers_state_and_signal_need_a_change_or_a_listener() {
        let mut ix = Index::default();
        ix.set_trigger(
            0,
            EntityId(1),
            Some(&trig(Watch::Prop { prop: EntityId(6) }, vec![On::State])),
        );
        ix.prop_state(0, EntityId(6), 2, 2, Cause::Fact);
        assert!(ix.drain(0).is_empty(), "no change, no event");
        ix.prop_state(0, EntityId(6), 2, 5, Cause::Fact);
        assert_eq!(
            fires(&ix.drain(0)),
            vec![(EntityId(1), Fire::State { from: 2, to: 5 }, None)]
        );
        // a state changed by a call is one deeper and waits a tick
        ix.prop_state(
            4,
            EntityId(6),
            5,
            0,
            Cause::Call {
                raiser: EntityId(9),
                depth: 4,
            },
        );
        assert_eq!(
            ix.take_failures(),
            vec![(EntityId(9), 1)],
            "depth 5 is past the limit and fails the raiser"
        );
        ix.prop_state(
            4,
            EntityId(6),
            5,
            0,
            Cause::Call {
                raiser: EntityId(9),
                depth: 3,
            },
        );
        assert!(ix.drain(4).is_empty());
        assert_eq!(ix.drain(5).len(), 1);
    }

    #[test]
    fn triggers_failure_needs_a_listener() {
        // a raise nobody hears is not a failure of the raiser, even past the depth limit
        let mut ix = Index::default();
        ix.signal(
            0,
            4,
            0,
            Cause::Call {
                raiser: EntityId(9),
                depth: MAX_DEPTH,
            },
        );
        ix.prop_state(
            0,
            EntityId(6),
            1,
            2,
            Cause::Call {
                raiser: EntityId(9),
                depth: MAX_DEPTH,
            },
        );
        assert!(ix.take_failures().is_empty());
    }
}
