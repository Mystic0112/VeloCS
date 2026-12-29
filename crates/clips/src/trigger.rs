use std::time::{Duration, Instant};

use csclient_store::ClipEvent;
use serde_json::json;

use crate::gsi::{Map, Sample};

const TAIL: Duration = Duration::from_secs(3);
const RESERVE: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Highlight {
    pub map: Map,
    pub started: Instant,
    pub kills: u32,
    pub headshots: u32,
    pub events: Vec<ClipEvent>,
    last: Instant,
    fast_pair: bool,
}

impl Highlight {
    fn new(map: Map, now: Instant) -> Self {
        Self {
            map,
            started: now,
            kills: 0,
            headshots: 0,
            events: Vec::new(),
            last: now,
            fast_pair: false,
        }
    }

    fn add(&mut self, now: Instant, kills: u32, headshots: u32) {
        if kills > 0 {
            // Um salto não informa o intervalo entre os abates do mesmo pacote.
            self.fast_pair |= self.kills > 0 && now.saturating_duration_since(self.last) < TAIL;
            self.last = now;
        }
        self.kills += kills;
        self.headshots += headshots;
        self.events.push(ClipEvent {
            t_ms: now.saturating_duration_since(self.started).as_millis() as i64,
            kind: "kill".into(),
            data: json!({"kills": kills, "headshots": headshots}),
        });
    }

    fn qualifies(&self) -> bool {
        self.kills >= 3 || self.fast_pair
    }

    fn limit(&self, buffer: Duration) -> Instant {
        self.started + buffer.saturating_sub(RESERVE)
    }
}

struct Round {
    map: Map,
    kills: u32,
    headshots: u32,
    ended: bool,
    segment: Option<Highlight>,
    closed_segment: Option<Highlight>,
}

#[derive(Default)]
pub struct Trigger {
    round: Option<Round>,
    pending: Vec<(Instant, Highlight)>,
}

impl Trigger {
    pub fn observe(&mut self, now: Instant, sample: Sample, buffer: Duration) {
        if matches!(
            sample.map.mode.as_str(),
            "deathmatch"
                | "gungame"
                | "armsrace"
                | "arms_race"
                | "ggprogressive"
                | "ggtrbomb"
                | "gungameprogressive"
                | "gungametrbomb"
        ) || sample.map.phase == "warmup"
        {
            self.finish(now, buffer);
            self.round = None;
            return;
        }
        let reset = self.round.as_ref().is_none_or(|round| {
            let final_update =
                sample.phase == "over" && round.map.round.checked_add(1) == Some(sample.map.round);
            round.map.name != sample.map.name
                || round.map.mode != sample.map.mode
                || (round.map.round != sample.map.round && !final_update)
                || sample.kills < round.kills
                || (round.ended && sample.phase == "freezetime")
        });
        if reset {
            self.finish(now, buffer);
            self.round = Some(Round {
                map: sample.map.clone(),
                kills: 0,
                headshots: 0,
                ended: false,
                segment: None,
                closed_segment: None,
            });
        }
        let Some(round) = &mut self.round else { return };
        if round.ended {
            return;
        }
        let kills = sample.kills.saturating_sub(round.kills);
        let headshots = sample.headshots.saturating_sub(round.headshots);
        round.kills = sample.kills;
        round.headshots = round.headshots.max(sample.headshots);
        let game_over = sample.map.phase == "gameover";
        if (kills > 0 || (headshots > 0 && round.segment.is_some()))
            && (sample.phase == "live" || (!reset && sample.phase == "over"))
        {
            round
                .segment
                .get_or_insert_with(|| Highlight::new(round.map.clone(), now))
                .add(now, kills, headshots);
        }
        if (sample.health == 0 && sample.phase == "live") || sample.phase == "over" || game_over {
            self.finish(now, buffer);
        }
    }

    fn finish(&mut self, now: Instant, buffer: Duration) {
        if let Some(round) = &mut self.round {
            round.ended = true;
            if let Some(segment) = round.segment.take() {
                if segment.qualifies() {
                    let at = now.max(segment.last + TAIL).min(segment.limit(buffer));
                    self.pending.push((at, segment.clone()));
                }
                round.closed_segment = Some(segment);
            }
        }
    }

    pub fn ready(&mut self, now: Instant, buffer: Duration) -> Vec<Highlight> {
        let mut ready = Vec::new();
        ready.extend(
            self.pending
                .extract_if(.., |(at, _)| now >= *at)
                .map(|(_, segment)| segment),
        );
        if let Some(round) = &mut self.round
            && round
                .segment
                .as_ref()
                .is_some_and(|segment| now >= segment.limit(buffer))
            && let Some(segment) = round.segment.take()
        {
            if segment.qualifies() {
                ready.push(segment.clone());
            }
            round.closed_segment = Some(segment);
        }
        ready
    }

    pub fn discard_segments(&mut self) {
        self.pending.clear();
        if let Some(round) = &mut self.round {
            round.segment = None;
        }
    }

    pub fn manual(&self, now: Instant, buffer: Duration) -> Option<Highlight> {
        let round = self.round.as_ref()?;
        let recent = round
            .segment
            .as_ref()
            .or(round.closed_segment.as_ref())
            .filter(|segment| now.saturating_duration_since(segment.started) < buffer);
        Some(recent.cloned().unwrap_or_else(|| {
            let mut result = Highlight::new(round.map.clone(), now);
            result.kills = round.kills;
            result.headshots = round.headshots;
            result
        }))
    }
}
