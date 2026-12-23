//! P0.2: does the Temporal Rust SDK survive `kill -9`?
//!
//! `spike-temporal worker` runs a worker; `spike-temporal chaos` starts a 200-step workflow,
//! kills and restarts the worker 20 times at random moments, sends signals while it is down
//! and up, and then checks the log every activity attempt wrote. `spike-temporal limits`
//! measures the payload limit of the server.
#![allow(unreachable_pub)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, WorkflowDescribeOptions, WorkflowGetResultOptions,
    WorkflowSignalOptions, WorkflowStartOptions,
};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::{
    ActivityOptions, ContinueAsNewOptions, Runtime, SyncWorkflowContext, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult,
};

const QUEUE: &str = "spike";
const STEPS: u32 = 200;
const KILLS: u32 = 20;
const STEPS_PER_RUN: u32 = 50;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    step: u32,
    log: String,
    notes: Vec<u32>,
    paused: bool,
    chained: u32,
}

pub struct Activities;

#[activities]
impl Activities {
    #[activity]
    pub async fn step(ctx: ActivityContext, input: (u32, String)) -> Result<u32, ActivityError> {
        let (step, log) = input;
        let attempt = ctx.info().attempt;
        append(&log, &format!("start {step} {attempt}\n"))?;
        let ms = rand::rng().random_range(10..60);
        tokio::time::sleep(Duration::from_millis(ms)).await;
        append(&log, &format!("done {step} {attempt}\n"))?;
        Ok(step)
    }

    #[activity]
    pub async fn blob(_ctx: ActivityContext, bytes: usize) -> Result<String, ActivityError> {
        Ok("x".repeat(bytes))
    }
}

fn append(path: &str, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())
}

fn lines(path: &str) -> usize {
    std::fs::read_to_string(path).unwrap_or_default().lines().count()
}

/// Whether the last attempt has started but not finished.
fn running(path: &str) -> bool {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .last()
        .is_some_and(|l| l.starts_with("start"))
}

#[workflow]
pub struct Steps {
    state: State,
}

#[workflow_methods]
impl Steps {
    #[init]
    fn new(_ctx: &WorkflowContextView, state: State) -> Self {
        Self { state }
    }

    #[run]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<State> {
        let end = ctx.state(|s| (s.state.step + STEPS_PER_RUN).min(STEPS));
        while ctx.state(|s| s.state.step) < end {
            ctx.wait_condition(|s| !s.state.paused).await?;
            let input = ctx.state(|s| (s.state.step, s.state.log.clone()));
            let options = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(2)).build();
            let done = ctx.execute_activity(Activities::step, input, options).await?;
            ctx.state_mut(|s| s.state.step = done + 1);
        }
        let mut state = ctx.state(|s| s.state.clone());
        if state.step < STEPS {
            state.chained += 1;
            ctx.continue_as_new(state.clone(), ContinueAsNewOptions::default())?;
        }
        Ok(state)
    }

    #[signal]
    pub fn note(&mut self, _ctx: &mut SyncWorkflowContext<Self>, n: u32) {
        self.state.notes.push(n);
    }

    #[signal]
    pub fn pause(&mut self, _ctx: &mut SyncWorkflowContext<Self>, paused: bool) {
        self.state.paused = paused;
    }
}

#[workflow]
#[derive(Default)]
pub struct Blob;

#[workflow_methods]
impl Blob {
    #[run]
    pub async fn run(ctx: &mut WorkflowContext<Self>, bytes: usize) -> WorkflowResult<usize> {
        let options = ActivityOptions::with_schedule_to_close_timeout(Duration::from_secs(5)).build();
        Ok(ctx
            .execute_activity(Activities::blob, bytes, options)
            .await?
            .len())
    }
}

async fn connect() -> Result<Client> {
    let url = std::env::var("AO_TEMPORAL_URL").context("AO_TEMPORAL_URL")?;
    let connection =
        Connection::connect(ConnectionOptions::new(url.parse::<temporalio_client::Url>()?).build()).await?;
    Ok(Client::new(connection, ClientOptions::new("default").build())?)
}

async fn worker() -> Result<()> {
    let runtime = Runtime::from_current_tokio(Default::default())?;
    let options = WorkerOptions::new(QUEUE)
        .register_workflow::<Steps>()?
        .register_workflow::<Blob>()?
        .register_activities(Activities)
        // After a crash the server keeps offering the workflow to the dead worker this long.
        .sticky_queue_schedule_to_start_timeout(Duration::from_secs(1))
        .build();
    Worker::new(&runtime, connect().await?, options)?.run().await?;
    Ok(())
}

fn spawn_worker() -> Result<tokio::process::Child> {
    Ok(tokio::process::Command::new(std::env::current_exe()?)
        .arg("worker")
        .kill_on_drop(true)
        .spawn()?)
}

async fn chaos() -> Result<()> {
    let client = connect().await?;
    let id = format!("spike-{}", rand::random::<u32>());
    let log = std::env::temp_dir()
        .join(format!("{id}.log"))
        .display()
        .to_string();
    let begun = Instant::now();
    let mut child = spawn_worker()?;
    let handle = client
        .start_workflow(
            Steps::run,
            State {
                log: log.clone(),
                ..State::default()
            },
            WorkflowStartOptions::new(QUEUE, id.as_str()).build(),
        )
        .await?;
    // Address the workflow by id only: `continue-as-new` changes the run id.
    let current = client.get_workflow_handle::<Steps>(id.as_str());
    let mut mid_activity = 0;
    for n in 0..KILLS {
        // Odd kills come at a random moment, even ones while an activity is running.
        let seen = lines(&log);
        let ms = rand::rng().random_range(100..600);
        tokio::time::sleep(Duration::from_millis(ms)).await;
        if n % 2 == 0 {
            let deadline = Instant::now() + Duration::from_secs(15);
            while lines(&log) <= seen + 2 || !running(&log) {
                ensure!(
                    Instant::now() < deadline,
                    "the workflow does not go on after a kill"
                );
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
        child.kill().await?;
        mid_activity += u32::from(running(&log));
        // Sent while no worker is alive.
        current
            .signal(Steps::note, n, WorkflowSignalOptions::default())
            .await?;
        if n == 7 {
            current
                .signal(Steps::pause, true, WorkflowSignalOptions::default())
                .await?;
        }
        child = spawn_worker()?;
        if n == 7 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let before = lines(&log);
            tokio::time::sleep(Duration::from_secs(2)).await;
            ensure!(before == lines(&log), "steps ran while paused");
            current
                .signal(Steps::pause, false, WorkflowSignalOptions::default())
                .await?;
        }
    }
    let state = tokio::time::timeout(
        Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await??;
    let took = begun.elapsed();
    child.kill().await?;

    let mut starts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut dones: BTreeMap<u32, u32> = BTreeMap::new();
    for line in std::fs::read_to_string(&log)?.lines() {
        let mut w = line.split(' ');
        let (kind, step) = (w.next().unwrap_or(""), w.next().unwrap_or("").parse::<u32>()?);
        *(if kind == "start" { &mut starts } else { &mut dones })
            .entry(step)
            .or_default() += 1;
    }
    println!("kills that hit a running activity: {mid_activity} of {KILLS}");
    println!(
        "steps finished: {} of {STEPS}, runs chained: {}",
        state.step, state.chained
    );
    println!("steps with an attempt done: {}", dones.len());
    println!(
        "steps attempted more than once: {}",
        starts.values().filter(|n| **n > 1).count()
    );
    println!(
        "steps whose work was DONE more than once: {}",
        dones.values().filter(|n| **n > 1).count()
    );
    println!(
        "signals received: {} of {KILLS}, in order: {}",
        state.notes.len(),
        state.notes.is_sorted()
    );
    println!("took {:.1} s with {KILLS} kills", took.as_secs_f64());
    ensure!(mid_activity >= KILLS / 2, "the kills missed the activities");
    ensure!(
        state.step == STEPS && dones.len() == STEPS as usize,
        "steps were lost"
    );
    ensure!(
        state.notes == (0..KILLS).collect::<Vec<_>>(),
        "signals were lost: {:?}",
        state.notes
    );
    ensure!(
        state.chained == STEPS / STEPS_PER_RUN - 1,
        "continue-as-new did not run"
    );
    Ok(())
}

async fn limits() -> Result<()> {
    let client = connect().await?;
    let mut child = spawn_worker()?;
    for bytes in [1_000_000usize, 1_900_000, 2_200_000] {
        let id = format!("spike-blob-{bytes}-{}", rand::random::<u32>());
        let h = client
            .start_workflow(Blob::run, bytes, WorkflowStartOptions::new(QUEUE, id).build())
            .await?;
        match h.get_result(WorkflowGetResultOptions::default()).await {
            Ok(n) => println!("activity result of {n} bytes: accepted"),
            Err(e) => println!(
                "activity result of {bytes} bytes: refused ({})",
                first_line(&format!("{e:?}"))
            ),
        }
        let d = h.describe(WorkflowDescribeOptions::default()).await?;
        println!("  history: {} events", d.history_length());
    }
    child.kill().await?;
    Ok(())
}

fn first_line(s: &str) -> String {
    s.chars().take(300).collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "error".into()))
        .with_writer(std::io::stderr)
        .init();
    match std::env::args().nth(1).as_deref() {
        Some("worker") => worker().await,
        Some("chaos") => chaos().await,
        Some("limits") => limits().await,
        _ => bail!("usage: spike-temporal worker|chaos|limits"),
    }
}
