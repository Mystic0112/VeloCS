use std::time::{Duration, Instant};

use csclient_clips::{
    gsi::{Map, Sample},
    trigger::Trigger,
};

const BUFFER: Duration = Duration::from_secs(30);

fn sample(kills: u32, headshots: u32) -> Sample {
    Sample {
        map: Map {
            name: "de_nuke".into(),
            mode: "competitive".into(),
            round: 1,
            phase: "live".into(),
        },
        phase: "live".into(),
        kills,
        headshots,
        health: 100,
    }
}

#[test]
fn three_kills_and_death_wait_for_tail_then_save_once() {
    let mut trigger = Trigger::default();
    let now = Instant::now();
    trigger.observe(now, sample(1, 1), BUFFER);
    trigger.observe(now + Duration::from_secs(4), sample(3, 2), BUFFER);
    let mut death = sample(3, 2);
    death.health = 0;
    trigger.observe(now + Duration::from_secs(5), death, BUFFER);
    assert!(
        trigger
            .ready(now + Duration::from_secs(6), BUFFER)
            .is_empty()
    );
    let saved = trigger.ready(now + Duration::from_secs(7), BUFFER);
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].kills, saved[0].headshots), (3, 2));
    assert_eq!(saved[0].events[1].t_ms, 4000);
    assert_eq!(saved[0].events[1].data["kills"], 2);
    assert_eq!(
        trigger
            .manual(now + Duration::from_secs(7), BUFFER)
            .unwrap()
            .events
            .len(),
        2
    );
    assert!(
        trigger
            .ready(now + Duration::from_secs(8), BUFFER)
            .is_empty()
    );
}

#[test]
fn fast_pair_has_strict_boundary_and_ends_with_round() {
    for (gap, expected) in [(2999, 1), (3000, 0), (4000, 0)] {
        let mut trigger = Trigger::default();
        let now = Instant::now();
        trigger.observe(now, sample(1, 0), BUFFER);
        trigger.observe(now + Duration::from_millis(gap), sample(2, 0), BUFFER);
        let mut over = sample(2, 0);
        over.phase = "over".into();
        trigger.observe(now + Duration::from_secs(8), over, BUFFER);
        assert_eq!(
            trigger.ready(now + Duration::from_secs(8), BUFFER).len(),
            expected
        );
    }
}

#[test]
fn two_kill_jump_has_no_known_interval() {
    let mut trigger = Trigger::default();
    let now = Instant::now();
    trigger.observe(now, sample(2, 1), BUFFER);
    let mut over = sample(2, 1);
    over.phase = "over".into();
    trigger.observe(now + Duration::from_secs(1), over, BUFFER);
    assert!(
        trigger
            .ready(now + Duration::from_secs(4), BUFFER)
            .is_empty()
    );
}

#[test]
fn counts_final_kill_when_round_number_advances_in_over_packet() {
    let mut trigger = Trigger::default();
    let now = Instant::now();
    trigger.observe(now, sample(2, 1), BUFFER);
    let mut over = sample(3, 2);
    over.map.round = 2;
    over.phase = "over".into();
    trigger.observe(now + Duration::from_secs(4), over, BUFFER);
    let saved = trigger.ready(now + Duration::from_secs(7), BUFFER);
    assert_eq!((saved[0].map.round, saved[0].kills), (1, 3));
}

#[test]
fn map_round_and_counter_reset_close_previous_segment() {
    for change in ["map", "round", "counter"] {
        let mut trigger = Trigger::default();
        let now = Instant::now();
        trigger.observe(now, sample(3, 1), BUFFER);
        let mut next = sample(0, 0);
        match change {
            "map" => next.map.name = "de_dust2".into(),
            "round" => next.map.round = 2,
            _ => {}
        }
        trigger.observe(now + Duration::from_secs(2), next, BUFFER);
        assert!(
            trigger
                .ready(now + Duration::from_secs(2), BUFFER)
                .is_empty()
        );
        let saved = trigger.ready(now + Duration::from_secs(3), BUFFER);
        assert_eq!(saved[0].map.name, "de_nuke");
        assert_eq!(saved[0].map.round, 1);
        assert_eq!(trigger.manual(now, BUFFER).unwrap().kills, 0);
    }
}

#[test]
fn closes_before_buffer_limit_and_starts_another_segment() {
    let mut trigger = Trigger::default();
    let now = Instant::now();
    trigger.observe(now, sample(3, 0), BUFFER);
    assert!(
        trigger
            .ready(now + Duration::from_secs(19), BUFFER)
            .is_empty()
    );
    let saved = trigger.ready(now + Duration::from_secs(20), BUFFER);
    assert_eq!(saved[0].kills, 3);
    trigger.observe(now + Duration::from_secs(21), sample(4, 0), BUFFER);
    trigger.observe(now + Duration::from_secs(22), sample(5, 1), BUFFER);
    let mut death = sample(5, 1);
    death.health = 0;
    trigger.observe(now + Duration::from_secs(22), death, BUFFER);
    let saved = trigger.ready(now + Duration::from_secs(25), BUFFER);
    assert_eq!((saved[0].kills, saved[0].headshots), (2, 1));
}

#[test]
fn ignores_other_modes_and_recovers_in_freeze_time() {
    let now = Instant::now();
    let mut trigger = Trigger::default();
    for mode in ["deathmatch", "gungame", "armsrace", "ggprogressive"] {
        let mut ignored = sample(10, 2);
        ignored.map.mode = mode.into();
        trigger.observe(now, ignored, BUFFER);
        assert!(trigger.manual(now, BUFFER).is_none());
    }
    let mut end = sample(0, 0);
    end.phase = "over".into();
    trigger.observe(now, end, BUFFER);
    let mut freeze = sample(0, 0);
    freeze.health = 0;
    freeze.phase = "freezetime".into();
    trigger.observe(now, freeze, BUFFER);
    trigger.observe(now, sample(3, 2), BUFFER);
    assert_eq!(
        trigger.ready(now + Duration::from_secs(20), BUFFER)[0].kills,
        3
    );
}
