//! Tiered protocol-level screen-control chaos & REAL subprocess `SIGKILL` crash-recovery tests
//! (`Spec 007` §3 / `FP-051` / `C-1`, `C-2`, `C-3`).
//!
//! - Daily CI gate (default): deterministic `C-1` RFB framing split/coalescing, `C-2` concurrent
//!   takeover/preempt/stale-release/restart chaos, and `C-3` REAL OS `SIGKILL` at BOTH
//!   `before-persist` and `after-persist-before-ack` pause points!
//! - Pre-release heavy regression (`#[ignore]`): 128-seed RFB fuzz, 30-seed x 150-step concurrent
//!   chaos, and 20-round double-boundary real `SIGKILL` (40 kills).

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use botseat_computer::screen::{ComputerControlStore, TakeoverRequest};
use botseat_core::rfb::{RFB_VERSION_3_8, RfbClientMessages, RfbError};

/// Simple deterministic xorshift64 PRNG controlled by `CONTROL_CHAOS_SEED`.
struct SeededRng(u64);

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, max: usize) -> usize {
        (self.next_u64() as usize) % max
    }
}

fn chaos_base_seed() -> u64 {
    std::env::var("CONTROL_CHAOS_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
}

fn gen_rfb_frame(rng: &mut SeededRng) -> (u8, bool, Vec<u8>) {
    match rng.range(10) {
        0 => (0, false, vec![0u8; 20]),
        1 => {
            let n = (rng.range(4) + 1) as u16;
            let mut b = vec![2, 0];
            b.extend_from_slice(&n.to_be_bytes());
            b.extend(vec![0u8; (n as usize) * 4]);
            (2, false, b)
        }
        2 => (3, false, vec![3, 0, 0, 0, 0, 0, 5, 0, 3, 32]),
        3 => (
            4,
            true,
            vec![4, 1, 0, 0, 0, 0, 0, (65 + rng.range(26)) as u8],
        ),
        4 => (5, true, vec![5, 0x01, 0, 10, 0, 20]),
        5 => (5, true, vec![5, 0x81, 0, 10, 0, 20, 0x02]),
        6 => {
            let len = rng.range(24) + 1;
            let mut b = vec![6, 0, 0, 0];
            b.extend_from_slice(&(len as i32).to_be_bytes());
            b.extend(vec![b'x'; len]);
            (6, true, b)
        }
        7 => (150, false, vec![150, 1, 0, 0, 0, 0, 5, 0, 3, 32]),
        8 => (250, true, vec![250, 0, 1, 1]),
        _ => (255, true, vec![255, 0, 0, 1, 0, 0, 0, 65, 0, 0, 0, 30]),
    }
}

fn run_rfb_framing_chaos(seeds: usize, frames_per_seed: usize) {
    let base = chaos_base_seed();
    for s in 0..seeds {
        let mut rng = SeededRng::new(base.wrapping_add(s as u64 + 1));
        let mut expected = vec![
            (None, false, RFB_VERSION_3_8.to_vec()),
            (None, false, vec![2]),
            (None, false, vec![0x42; 16]),
            (None, false, vec![1]),
        ];
        for _ in 0..frames_per_seed {
            let (kind, is_in, bytes) = gen_rfb_frame(&mut rng);
            expected.push((Some(kind), is_in, bytes));
        }

        let wire: Vec<u8> = expected.iter().flat_map(|(_, _, b)| b.clone()).collect();
        let mut parser = RfbClientMessages::new();
        let mut parsed = Vec::new();
        let mut offset = 0usize;
        while offset < wire.len() {
            let step = (rng.range(80) + 1).min(wire.len() - offset);
            parsed.extend(parser.push(&wire[offset..offset + step]).unwrap());
            offset += step;
        }

        assert_eq!(parser.buffered_len(), 0);
        assert_eq!(parsed.len(), expected.len());
        let rebuilt: Vec<u8> = parsed.iter().flat_map(|m| m.bytes.clone()).collect();
        assert_eq!(rebuilt, wire);

        for (got, (exp_kind, exp_in, exp_bytes)) in parsed.iter().zip(expected.iter()) {
            assert_eq!(got.message_type, *exp_kind);
            assert_eq!(got.is_input, *exp_in);
            assert_eq!(&got.bytes, exp_bytes);
        }

        // Unknown extension must fail closed
        assert_eq!(
            parser.push(&[249, 0, 0]).unwrap_err(),
            RfbError::UnsupportedMessageType(249)
        );
    }
}

fn run_seeded_control_chaos(seeds: usize, steps_per_seed: usize) {
    let base = chaos_base_seed();
    let devices = ["dev-a", "dev-b", "dev-c"];

    for s in 0..seeds {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = ComputerControlStore::open(tmp.path()).unwrap();
        let mut rng = SeededRng::new(base.wrapping_add(1000 + s as u64));

        let mut model_owner: Option<String> = None;
        let mut model_gen: u64 = 0;

        for _ in 0..steps_per_seed {
            let dev = devices[rng.range(devices.len())];
            match rng.range(5) {
                0 => {
                    // Normal takeover without force
                    let res = store.takeover(
                        "bot-chaos",
                        &TakeoverRequest {
                            cwd: None,
                            active: true,
                            renew: false,
                            activity: true,
                            control_id: Some(dev.to_owned()),
                            generation: None,
                            force: false,
                        },
                    );
                    if model_owner.is_none() || model_owner.as_deref() == Some(dev) {
                        let ok = res.unwrap();
                        model_gen += 1;
                        model_owner = Some(dev.to_owned());
                        assert_eq!(ok.control_session.generation, model_gen);
                        assert_eq!(ok.control_session.id.as_deref(), Some(dev));
                    } else {
                        assert_eq!(res.unwrap_err().code(), "screen_control_busy");
                    }
                }
                1 => {
                    // Force preempt
                    let ok = store
                        .takeover(
                            "bot-chaos",
                            &TakeoverRequest {
                                cwd: None,
                                active: true,
                                renew: false,
                                activity: true,
                                control_id: Some(dev.to_owned()),
                                generation: None,
                                force: true,
                            },
                        )
                        .unwrap();
                    model_gen += 1;
                    model_owner = Some(dev.to_owned());
                    assert_eq!(ok.control_session.generation, model_gen);
                }
                2 => {
                    // Release (possibly stale!)
                    let supplied_gen = if rng.range(2) == 0 {
                        model_gen
                    } else {
                        model_gen.saturating_sub(1)
                    };
                    let ok = store
                        .takeover(
                            "bot-chaos",
                            &TakeoverRequest {
                                cwd: None,
                                active: false,
                                renew: false,
                                activity: false,
                                control_id: Some(dev.to_owned()),
                                generation: Some(supplied_gen),
                                force: false,
                            },
                        )
                        .unwrap();
                    if model_owner.as_deref() == Some(dev) && supplied_gen == model_gen {
                        model_gen += 1;
                        model_owner = None;
                        assert!(!ok.ignored);
                    } else {
                        assert!(ok.ignored);
                    }
                }
                3 => {
                    // Simulated crash/restart: reload store from computer-control.json
                    store = ComputerControlStore::open(tmp.path()).unwrap();
                }
                _ => {
                    // Renew current owner
                    let _ = store.takeover(
                        "bot-chaos",
                        &TakeoverRequest {
                            cwd: None,
                            active: true,
                            renew: true,
                            activity: true,
                            control_id: Some(dev.to_owned()),
                            generation: None,
                            force: false,
                        },
                    );
                }
            }

            // Invariant: at most ONE device has viewer_may_input == true, matching model state!
            let sess = store.current_session("bot-chaos");
            assert_eq!(sess.id, model_owner);
            assert_eq!(sess.generation, model_gen);

            let allowed_count = devices
                .iter()
                .filter(|d| store.viewer_may_input("bot-chaos", Some(d), Some(model_gen)))
                .count();
            if model_owner.is_some() {
                assert_eq!(allowed_count, 1);
                assert!(!store.agent_may_input("bot-chaos"));
            } else {
                assert_eq!(allowed_count, 0);
                assert!(store.agent_may_input("bot-chaos"));
            }
        }
    }
}

#[cfg(unix)]
fn spawn_worker_and_sigkill_at(
    worker_bin: &Path,
    state_dir: &Path,
    bot_id: &str,
    control_id: &str,
    pause_at: &str,
) {
    let mut child = Command::new(worker_bin)
        .args([
            "--state-dir",
            &state_dir.display().to_string(),
            "--bot-id",
            bot_id,
            "--control-id",
            control_id,
            "--force",
            "--pause-at",
            pause_at,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn control-chaos-worker");

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        line.trim(),
        format!("READY:{pause_at}"),
        "worker must signal exact pause boundary"
    );

    // Deliver REAL OS SIGKILL (`kill -9`)!
    let pid = child.id() as libc::pid_t;
    let rc = unsafe { libc::kill(pid, libc::SIGKILL) };
    assert_eq!(rc, 0, "SIGKILL failed");
    let status = child.wait().unwrap();
    assert!(!status.success(), "child must terminate by SIGKILL");
}

#[cfg(unix)]
fn run_real_sigkill_double_boundary_rounds(rounds: usize) {
    let worker_bin = Path::new(env!("CARGO_BIN_EXE_control-chaos-worker"));
    let tmp = tempfile::tempdir().unwrap();
    let bot_id = "bot-sigkill";

    // Establish initial owner `dev-initial` at generation 1.
    let initial_store = ComputerControlStore::open(tmp.path()).unwrap();
    let init_res = initial_store
        .takeover(
            bot_id,
            &TakeoverRequest {
                cwd: None,
                active: true,
                renew: false,
                activity: true,
                control_id: Some("dev-initial".into()),
                generation: None,
                force: false,
            },
        )
        .unwrap();
    assert_eq!(init_res.control_session.generation, 1);

    let mut expected_owner = "dev-initial".to_owned();
    let mut expected_gen = 1u64;

    for r in 0..rounds {
        let candidate_before = format!("dev-before-{r}");
        let candidate_after = format!("dev-after-{r}");

        // Boundary 1: SIGKILL BEFORE persist -> MUST preserve previous owner & previous generation!
        spawn_worker_and_sigkill_at(
            worker_bin,
            tmp.path(),
            bot_id,
            &candidate_before,
            "before-persist",
        );
        let reloaded_before = ComputerControlStore::open(tmp.path()).unwrap();
        let sess_before = reloaded_before.current_session(bot_id);
        assert_eq!(sess_before.id.as_deref(), Some(expected_owner.as_str()));
        assert_eq!(sess_before.generation, expected_gen);

        // Boundary 2: SIGKILL AFTER atomic rename & fsync, BEFORE ACK -> MUST converge to new owner!
        spawn_worker_and_sigkill_at(
            worker_bin,
            tmp.path(),
            bot_id,
            &candidate_after,
            "after-persist-before-ack",
        );
        let reloaded_after = ComputerControlStore::open(tmp.path()).unwrap();
        let sess_after = reloaded_after.current_session(bot_id);
        assert_eq!(sess_after.id.as_deref(), Some(candidate_after.as_str()));
        assert_eq!(sess_after.generation, expected_gen + 1);

        // Delayed release from previous owner at stale generation MUST be ignored!
        let stale_release = reloaded_after
            .takeover(
                bot_id,
                &TakeoverRequest {
                    cwd: None,
                    active: false,
                    renew: false,
                    activity: false,
                    control_id: Some(expected_owner.clone()),
                    generation: Some(expected_gen),
                    force: false,
                },
            )
            .unwrap();
        assert!(stale_release.ignored);
        assert_eq!(
            stale_release.control_session.id.as_deref(),
            Some(candidate_after.as_str())
        );

        expected_owner = candidate_after;
        expected_gen += 1;
    }
}

/// Daily CI Gate (`C-1`): deterministic RFB split/coalescing framing chaos.
#[test]
fn c1_daily_rfb_framing_chaos() {
    run_rfb_framing_chaos(4, 40);
}

/// Daily CI Gate (`C-2`): deterministic multi-device concurrent takeover/release/restart chaos.
#[test]
fn c2_daily_seeded_control_chaos() {
    run_seeded_control_chaos(2, 40);
}

/// Daily CI Gate (`C-3`): deterministic single-round double-boundary REAL subprocess `SIGKILL` recovery.
#[cfg(unix)]
#[test]
fn c3_daily_real_sigkill_crash_recovery() {
    run_real_sigkill_double_boundary_rounds(1);
}

/// Pre-release heavy regression (`C-1` release gate): 128 seeds x 80 random RFB frames.
#[test]
#[ignore]
fn c1_release_128_seed_rfb_fuzz() {
    run_rfb_framing_chaos(128, 80);
}

/// Pre-release heavy regression (`C-2` release gate): 30 seeds x 150 concurrent steps.
#[test]
#[ignore]
fn c2_release_30_seed_150_step_control_chaos() {
    run_seeded_control_chaos(30, 150);
}

/// Pre-release heavy regression (`C-3` release gate): 20 rounds double-boundary REAL `SIGKILL` (40 kills).
#[cfg(unix)]
#[test]
#[ignore]
fn c3_release_20_round_real_sigkill_stress() {
    run_real_sigkill_double_boundary_rounds(20);
}
