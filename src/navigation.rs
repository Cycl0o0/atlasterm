// SPDX-License-Identifier: AGPL-3.0-only
//! Turn-by-turn guidance along a planned route: where the user is on it,
//! the next maneuver and its distance, what to say and when, leaving the
//! route and arriving; and the platform's voice and notifications.
//!
//! Mapbox routes carry localized spoken instructions, each to be said a
//! given distance before the next maneuver. The routes of the other
//! services and public transport itineraries (steps without spoken
//! instructions) get instructions made from their steps: the step itself
//! when it starts, and the next one as it nears.

use crate::routing::{Route, TravelMode};
use crate::utils::LatLon;
use crate::utils::geodesy;
use std::collections::HashSet;
use std::time::Duration;

/// Meters per degree of latitude (mean Earth radius).
const M_PER_DEG: f64 = 111_195.08;
/// Fixes this far behind the progress already made are unlikely to be the
/// right match (the route may pass the same place twice).
const BACKTRACK_M: f64 = 30.0;
const BACKTRACK_PENALTY_M: f64 = 100.0;
/// Consecutive fixes away from the route before it counts as left.
const OFF_ROUTE_FIXES: u32 = 3;

/// The state of guidance after a position.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// Index of the step being travelled; its end is the next maneuver.
    pub step: usize,
    /// Meters to the next maneuver.
    pub to_next_m: f64,
    pub remaining_m: f64,
    pub remaining_s: f64,
    /// Meters between the position and the route.
    pub off_route_m: f64,
    pub off_route: bool,
}

/// Something to act on after a position.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// An instruction to say (and show).
    Say(String),
    /// The user has left the route (once per departure from it).
    OffRoute,
    Arrived,
}

/// Guidance along one route.
#[derive(Debug, Clone)]
pub struct Guide {
    route: Route,
    /// Distance along the geometry at each of its points.
    along: Vec<f64>,
    /// Distance along the geometry at which each step starts.
    step_start: Vec<f64>,
    /// Spoken instructions per step: meters before the step's end, text.
    voice: Vec<Vec<(f64, String)>>,
    /// The route has no spoken instructions of its own.
    generated: bool,
    progress_m: f64,
    off_route_fixes: u32,
    off_route: bool,
    arrived: bool,
    spoken: HashSet<(usize, usize)>,
}

/// Closest point of segment `a`–`b` to `p`: fraction along it, distance.
fn project(p: LatLon, a: LatLon, b: LatLon) -> (f64, f64) {
    let k = a.lat.to_radians().cos();
    let (bx, by) = ((b.lon - a.lon) * k * M_PER_DEG, (b.lat - a.lat) * M_PER_DEG);
    let (px, py) = ((p.lon - a.lon) * k * M_PER_DEG, (p.lat - a.lat) * M_PER_DEG);
    let len2 = bx * bx + by * by;
    let t = if len2 <= f64::EPSILON { 0.0 } else { ((px * bx + py * by) / len2).clamp(0.0, 1.0) };
    let (dx, dy) = (px - t * bx, py - t * by);
    (t, (dx * dx + dy * dy).sqrt())
}

/// Distances at which the next maneuver is announced, by mode.
fn thresholds(mode: TravelMode) -> &'static [f64] {
    match mode {
        TravelMode::Driving | TravelMode::DrivingTraffic => &[1000.0, 300.0, 40.0],
        TravelMode::Cycling => &[200.0, 30.0],
        TravelMode::Walking | TravelMode::Transit => &[100.0, 15.0],
    }
}

fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

impl Guide {
    pub fn new(route: Route) -> Guide {
        let mut along = Vec::with_capacity(route.geometry.len());
        let mut total = 0.0;
        for (i, p) in route.geometry.iter().enumerate() {
            if i > 0 {
                total += geodesy::distance_m(route.geometry[i - 1], *p);
            }
            along.push(total);
        }
        let mut guide = Guide {
            along,
            step_start: Vec::new(),
            voice: Vec::new(),
            generated: route.steps.iter().all(|s| s.voice.is_empty()),
            progress_m: 0.0,
            off_route_fixes: 0,
            off_route: false,
            arrived: false,
            spoken: HashSet::new(),
            route,
        };
        // Each step starts where its maneuver projects onto the route, in order.
        let mut previous = 0.0;
        for (i, step) in guide.route.steps.iter().enumerate() {
            let at = if i == 0 { 0.0 } else { guide.locate(step.location, previous, true).0 };
            previous = at.max(previous);
            guide.step_start.push(previous);
        }
        guide.voice = (0..guide.route.steps.len()).map(|i| guide.instructions_for(i)).collect();
        guide
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    pub fn total_m(&self) -> f64 {
        self.along.last().copied().unwrap_or(0.0)
    }

    fn step_end(&self, step: usize) -> f64 {
        self.step_start.get(step + 1).copied().unwrap_or_else(|| self.total_m())
    }

    /// Spoken instructions of a step: its own, or made from the steps.
    fn instructions_for(&self, i: usize) -> Vec<(f64, String)> {
        let step = &self.route.steps[i];
        if !self.generated {
            return step.voice.clone();
        }
        let length = self.step_end(i) - self.step_start[i];
        let mut out = Vec::new();
        // When the step starts: the first one, and each public transport leg.
        if i == 0 || !self.route.legs.is_empty() {
            out.push((length, step.instruction.clone()));
        }
        let Some(next) = self.route.steps.get(i + 1) else { return out };
        if let Some(leg) = self.route.legs.get(i).filter(|l| !l.is_walk()) {
            // Riding: a reminder before the stop to get off at.
            out.push(((length / 2.0).min(400.0), format!("Get off at {} soon.", leg.to.name)));
            return out;
        }
        let limits = thresholds(self.route.mode);
        for (k, t) in limits.iter().enumerate() {
            let last = k + 1 == limits.len();
            if last {
                out.push((*t, next.instruction.clone()));
            } else if *t < length - 20.0 {
                out.push((
                    *t,
                    format!(
                        "In {}, {}",
                        crate::utils::format::distance(*t, crate::utils::format::Units::Metric),
                        lowercase_first(&next.instruction)
                    ),
                ));
            }
        }
        out
    }

    /// Where `p` lies on the route (distance along it, distance from it),
    /// preferring matches ahead of `from` (all of the route with `ahead`).
    fn locate(&self, p: LatLon, from: f64, ahead: bool) -> (f64, f64) {
        let g = &self.route.geometry;
        if g.len() < 2 {
            return (0.0, g.first().map_or(0.0, |a| geodesy::distance_m(*a, p)));
        }
        let mut best = (0.0, f64::INFINITY, f64::INFINITY); // along, distance, score
        for i in 0..g.len() - 1 {
            let (t, d) = project(p, g[i], g[i + 1]);
            let at = self.along[i] + t * (self.along[i + 1] - self.along[i]);
            let behind = if ahead { at < from - 1.0 } else { at < from - BACKTRACK_M };
            if ahead && behind {
                continue;
            }
            let score = d + if behind { BACKTRACK_PENALTY_M } else { 0.0 };
            if score < best.2 {
                best = (at, d, score);
            }
        }
        (best.0, best.1)
    }

    /// The step containing distance `at` along the route.
    fn step_at(&self, at: f64) -> usize {
        self.step_start.iter().rposition(|s| *s <= at + 1.0).unwrap_or(0)
    }

    fn progress_at(&self, at: f64, off_route_m: f64) -> Progress {
        let step = self.step_at(at);
        let to_next = (self.step_end(step) - at).max(0.0);
        let steps = &self.route.steps;
        let length = (self.step_end(step) - self.step_start.get(step).copied().unwrap_or(0.0)).max(1.0);
        let current = steps.get(step).map_or(0.0, |s| s.duration_s * (to_next / length).min(1.0));
        let later: f64 = steps.iter().skip(step + 1).map(|s| s.duration_s).sum();
        Progress {
            step,
            to_next_m: to_next,
            remaining_m: (self.total_m() - at).max(0.0),
            remaining_s: current + later,
            off_route_m,
            off_route: self.off_route,
        }
    }

    /// Guidance before the first position.
    pub fn start(&self) -> Progress {
        self.progress_at(0.0, 0.0)
    }

    /// Takes a new position (with its accuracy radius).
    pub fn update(&mut self, position: LatLon, accuracy_m: Option<f64>) -> (Progress, Vec<Event>) {
        let mut events = Vec::new();
        let (at, distance) = self.locate(position, self.progress_m, false);
        let base: f64 = match self.route.mode {
            TravelMode::Driving | TravelMode::DrivingTraffic => 50.0,
            _ => 35.0,
        };
        let limit = base.max(1.5 * accuracy_m.unwrap_or(0.0));
        if distance > limit {
            self.off_route_fixes += 1;
            if self.off_route_fixes >= OFF_ROUTE_FIXES && !self.off_route {
                self.off_route = true;
                events.push(Event::OffRoute);
            }
            return (self.progress_at(self.progress_m, distance), events);
        }
        self.off_route_fixes = 0;
        self.off_route = false;
        self.progress_m = at.max(self.progress_m - BACKTRACK_M).max(0.0);
        let progress = self.progress_at(self.progress_m, distance);

        // The instructions reached in the current step; only the latest is
        // said when several were passed at once.
        let step = progress.step;
        let reached: Vec<usize> = self
            .voice
            .get(step)
            .map(|v| {
                v.iter()
                    .enumerate()
                    .filter(|(k, (before, _))| progress.to_next_m <= before + 5.0 && !self.spoken.contains(&(step, *k)))
                    .map(|(k, _)| k)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(&last) = reached.last() {
            events.push(Event::Say(self.voice[step][last].1.clone()));
        }
        self.spoken.extend(reached.into_iter().map(|k| (step, k)));

        let arrive_m =
            if matches!(self.route.mode, TravelMode::Driving | TravelMode::DrivingTraffic) { 40.0 } else { 20.0 };
        let destination = self.route.geometry.last().copied();
        if !self.arrived
            && (progress.remaining_m < arrive_m
                || destination.is_some_and(|d| geodesy::distance_m(d, position) < arrive_m))
        {
            self.arrived = true;
            if self.generated {
                events.push(Event::Say("You have arrived.".into()));
            }
            events.push(Event::Arrived);
        }
        (progress, events)
    }
}

// ----- Voice and notifications -----

/// The notification of the next instruction.
const NOTIFICATION_ID: &str = "atlasterm-navigation";
/// Helper programs that have not finished by then are stopped (Termux:API
/// commands never end when the Termux:API app is missing).
const HELPER_LIMIT: Duration = Duration::from_secs(30);

/// Runs a helper program in the background; `Err` when it cannot start.
fn run_helper(program: &str, args: &[&str], env: &[(&str, &str)]) -> Result<(), String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| format!("{program}: {e}"))?;
    tokio::spawn(async move {
        let _ = tokio::time::timeout(HELPER_LIMIT, child.wait()).await;
    });
    Ok(())
}

/// Says `text` with the platform's speech: termux-tts-speak (Android),
/// say (macOS), spd-say or espeak (Linux and others), Windows speech.
pub fn speak(text: &str) -> Result<(), String> {
    if cfg!(target_os = "android") {
        // `--`: an instruction is never read as an option.
        run_helper("termux-tts-speak", &["--", text], &[])
    } else if cfg!(target_os = "macos") {
        run_helper("say", &["--", text], &[])
    } else if cfg!(windows) {
        // The text travels in the environment, never inside the script.
        let script = "Add-Type -AssemblyName System.Speech; \
            (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak($env:ATLASTERM_SPEECH)";
        run_helper(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", script],
            &[("ATLASTERM_SPEECH", text)],
        )
    } else {
        run_helper("spd-say", &["--", text], &[]).or_else(|_| run_helper("espeak", &["--", text], &[]))
    }
}

/// Shows (or replaces) the navigation notification: Termux:API on Android,
/// notify-send on Linux and BSDs, Notification Center on macOS.
pub fn notify(title: &str, text: &str) -> Result<(), String> {
    if cfg!(target_os = "android") {
        run_helper(
            "termux-notification",
            &["--id", NOTIFICATION_ID, "--title", title, "--content", text, "--alert-once", "--ongoing"],
            &[],
        )
    } else if cfg!(target_os = "macos") {
        let script = ["on run argv", "display notification (item 2 of argv) with title (item 1 of argv)", "end run"];
        run_helper("osascript", &["-e", script[0], "-e", script[1], "-e", script[2], title, text], &[])
    } else if cfg!(windows) {
        Err("notifications are not available on Windows".into())
    } else {
        let hint = format!("string:x-canonical-private-synchronous:{NOTIFICATION_ID}");
        run_helper("notify-send", &["--app-name=AtlasTerm", "--hint", &hint, "--", title, text], &[])
    }
}

/// Removes the navigation notification where it stays (Android).
pub fn clear_notification() {
    if cfg!(target_os = "android") {
        let _ = run_helper("termux-notification-remove", &[NOTIFICATION_ID], &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::{Maneuver, RouteStep};

    /// 500 m east along the equator, then 500 m north.
    fn route(voice: bool) -> Route {
        let east = 500.0 / M_PER_DEG;
        let a = LatLon { lat: 0.0, lon: 0.0 };
        let b = LatLon { lat: 0.0, lon: east };
        let c = LatLon { lat: east, lon: east };
        let step = |instruction: &str, kind: &str, location, voice: Vec<(f64, String)>| RouteStep {
            instruction: instruction.into(),
            maneuver: Maneuver { kind: kind.into(), modifier: None },
            distance_m: 500.0,
            duration_s: 360.0,
            location,
            bearing_after: None,
            travel: None,
            voice,
        };
        let v = |items: &[(f64, &str)]| {
            if voice { items.iter().map(|(d, t)| (*d, (*t).to_owned())).collect() } else { Vec::new() }
        };
        Route {
            mode: TravelMode::Walking,
            provider: "test",
            distance_m: 1000.0,
            duration_s: 720.0,
            summary: String::new(),
            geometry: vec![a, b, c],
            steps: vec![
                step(
                    "Head east",
                    "depart",
                    a,
                    v(&[(500.0, "Head east, then turn left"), (60.0, "In 60 meters, turn left")]),
                ),
                step("Turn left", "turn", b, v(&[(20.0, "You will arrive")])),
                RouteStep { distance_m: 0.0, duration_s: 0.0, ..step("Arrive", "arrive", c, Vec::new()) },
            ],
            legs: Vec::new(),
            departure: None,
            arrival: None,
            transfers: None,
        }
    }

    fn at(east_m: f64, north_m: f64) -> LatLon {
        LatLon { lat: north_m / M_PER_DEG, lon: east_m / M_PER_DEG }
    }

    fn said(events: &[Event]) -> Vec<String> {
        events.iter().filter_map(|e| if let Event::Say(s) = e { Some(s.clone()) } else { None }).collect()
    }

    #[test]
    fn follows_the_route_and_speaks_at_the_right_places() {
        let mut g = Guide::new(route(true));
        // The test geometry is spherical; lengths are measured on the ellipsoid.
        assert!((g.total_m() - 1000.0).abs() < 5.0, "{}", g.total_m());
        let (p, e) = g.update(at(5.0, 2.0), Some(5.0));
        assert_eq!((p.step, said(&e)), (0, vec!["Head east, then turn left".to_owned()]));
        assert!((p.to_next_m - 495.0).abs() < 5.0 && (p.remaining_m - 995.0).abs() < 5.0, "{p:?}");
        // Halfway along the first step: nothing new to say; time scales.
        let (p, e) = g.update(at(250.0, -3.0), None);
        assert!(e.is_empty() && (p.remaining_s - 540.0).abs() < 3.0, "{p:?} {e:?}");
        // Close to the turn.
        let (_, e) = g.update(at(445.0, 0.0), None);
        assert_eq!(said(&e), ["In 60 meters, turn left"]);
        // Around the corner, on the second step; then arriving.
        let (p, e) = g.update(at(500.0, 100.0), None);
        assert_eq!((p.step, e.len()), (1, 0));
        let (p, e) = g.update(at(500.0, 490.0), None);
        assert!(e.contains(&Event::Say("You will arrive".into())) && e.contains(&Event::Arrived), "{e:?} {p:?}");
        // Arrival is reported once.
        assert!(!g.update(at(500.0, 495.0), None).1.contains(&Event::Arrived));
    }

    #[test]
    fn leaving_the_route() {
        let mut g = Guide::new(route(true));
        g.update(at(100.0, 0.0), Some(5.0));
        // One stray fix is not enough; three are.
        assert!(g.update(at(150.0, 80.0), Some(5.0)).1.is_empty());
        assert!(g.update(at(160.0, 90.0), Some(5.0)).1.is_empty());
        let (p, e) = g.update(at(170.0, 100.0), Some(5.0));
        assert!(p.off_route && e == vec![Event::OffRoute], "{p:?} {e:?}");
        assert!(g.update(at(170.0, 110.0), Some(5.0)).1.is_empty(), "reported once");
        // A poor accuracy widens the tolerance.
        let mut g = Guide::new(route(true));
        for _ in 0..4 {
            assert!(!g.update(at(150.0, 80.0), Some(100.0)).0.off_route);
        }
        // Back on the route.
        let (p, _) = g.update(at(200.0, 1.0), Some(5.0));
        assert!(!p.off_route);
    }

    #[test]
    fn makes_instructions_without_voice_data() {
        let mut g = Guide::new(route(false));
        assert_eq!(said(&g.update(at(1.0, 0.0), None).1), ["Head east"]);
        assert_eq!(said(&g.update(at(405.0, 0.0), None).1), ["In 100 m, turn left"]);
        assert_eq!(said(&g.update(at(490.0, 0.0), None).1), ["Turn left"]);
        let e = g.update(at(500.0, 495.0), None).1;
        assert!(e.contains(&Event::Say("You have arrived.".into())) && e.contains(&Event::Arrived));
    }

    #[test]
    fn does_not_jump_back_on_a_route_crossing_itself() {
        // Out and back along the same line.
        let east = 300.0 / M_PER_DEG;
        let mut r = route(false);
        r.geometry = vec![at(0.0, 0.0), LatLon { lat: 0.0, lon: east }, at(0.0, 1.0)];
        let mut g = Guide::new(r);
        g.update(at(150.0, 0.0), None);
        g.update(at(299.0, 0.0), None);
        // Coming back past the middle: matched on the way back, not out.
        let (p, _) = g.update(at(150.0, 0.5), None);
        assert!(p.remaining_m < 200.0, "{p:?}");
    }
}
