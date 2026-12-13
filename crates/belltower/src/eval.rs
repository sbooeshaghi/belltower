//! Local evaluation CLI. Execution uses the canonical client; artifacts use bt-eval.
use bt_client::BelltowerClient;
use bt_core::{BelltowerError, Result};
use bt_eval::{Grade, RunOptions, Target, Task};
use clap::{Args, Subcommand};
use std::{path::PathBuf, time::Duration};

#[derive(Args, Debug)]
pub struct EvalArgs {
    #[command(subcommand)]
    command: EvalCommand,
}
impl EvalArgs {
    /// These commands only consume frozen evidence supplied by the operator.
    pub(super) fn offline(&self) -> bool {
        matches!(
            self.command,
            EvalCommand::Inspect { .. }
                | EvalCommand::Review { .. }
                | EvalCommand::Report { .. }
                | EvalCommand::Compare { .. }
        )
    }
}

#[derive(Subcommand, Debug)]
enum EvalCommand {
    /// Run an independent trial for each target × seed × repeat.
    Run {
        task: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, required = true, value_name = "CONNECTION:MODEL")]
        target: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        seeds: Vec<i64>,
        #[arg(long, default_value_t = 1)]
        repeats: u32,
        #[command(flatten)]
        host: Host,
    },
    /// Freeze interrupted trials without replaying them; execute unstarted trials.
    Recover {
        run: PathBuf,
        /// Freeze existing attempts without starting the remaining matrix.
        #[arg(long)]
        freeze_only: bool,
        #[command(flatten)]
        host: Host,
    },
    /// Run a native grader agent against one verified frozen trial.
    Grade {
        run: PathBuf,
        trial: String,
        #[arg(long)]
        target: String,
        #[command(flatten)]
        host: Host,
    },
    /// Inspect the frozen evidence and print a review template.
    Inspect {
        run: PathBuf,
        trial: String,
        #[arg(long)]
        json: bool,
    },
    /// Append a human review tied to the exact snapshot inspected.
    Review {
        run: PathBuf,
        trial: String,
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        reviewer: String,
        #[arg(long)]
        scores: PathBuf,
    },
    /// Write an offline HTML review queue with tests, code, and native traces.
    Report {
        #[arg(required = true)]
        runs: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Compare all trials, retaining separate check, self, grader and human scores.
    Compare {
        run: PathBuf,
        #[arg(long)]
        json: bool,
    },
}
#[derive(Args, Debug)]
struct Host {
    #[arg(long)]
    server: String,
    /// SQLite database of this local Belltower server.
    #[arg(long)]
    database: PathBuf,
    #[arg(long, default_value_t = 240)]
    timeout_secs: u64,
}
fn target(value: &str) -> bt_eval::Result<Target> {
    let (connection, model) = value
        .split_once(':')
        .ok_or("target must be CONNECTION:MODEL")?;
    if connection.is_empty() || model.is_empty() {
        return Err("connection and model are required".into());
    }
    Ok(Target {
        connection: connection.into(),
        model: model.into(),
    })
}
impl Host {
    fn client(&self) -> bt_eval::Result<BelltowerClient> {
        Ok(BelltowerClient::new_discovering_auth(self.server.parse()?)?)
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }
}
pub async fn execute(args: EvalArgs) -> Result<()> {
    execute_inner(args)
        .await
        .map_err(|e| BelltowerError::Runtime(e.to_string()))
}
async fn execute_inner(args: EvalArgs) -> bt_eval::Result<()> {
    match args.command {
        EvalCommand::Run {
            task,
            out,
            target: targets,
            seeds,
            repeats,
            host,
        } => {
            let task: Task = bt_eval::read_json(&task)?;
            let targets = targets
                .iter()
                .map(|t| target(t))
                .collect::<bt_eval::Result<Vec<_>>>()?;
            bt_eval::run(
                &host.client()?,
                &host.database,
                &out,
                task,
                RunOptions {
                    targets,
                    seeds,
                    repeats,
                    timeout: host.timeout(),
                },
            )
            .await?;
            print_compare(bt_eval::compare(&out)?, false);
        }
        EvalCommand::Recover {
            run,
            host,
            freeze_only,
        } => {
            if freeze_only {
                bt_eval::recover_started(&host.client()?, &host.database, &run, host.timeout())
                    .await?;
            } else {
                bt_eval::recover(&host.client()?, &host.database, &run, host.timeout()).await?;
            }
            print_compare(bt_eval::compare(&run)?, false);
        }
        EvalCommand::Grade {
            run,
            trial,
            target: model,
            host,
        } => {
            let assessment = bt_eval::grade(
                &host.client()?,
                &host.database,
                &run,
                &trial,
                target(&model)?,
                host.timeout(),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&assessment)?);
            if assessment.grade.is_none() {
                return Err(
                    "grader did not produce a valid rubric assessment; attempt and trace retained"
                        .into(),
                );
            }
        }
        EvalCommand::Inspect { run, trial, json } => {
            let value = bt_eval::inspect(&run, &trial)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!(
                    "Snapshot: {}\nOutcome: {}\n\nTask: {}\n\nAnswer:\n{}\n\nArtifacts:\n{}\n\nRubric:\n{}\n\nTrace: {}",
                    value["snapshot"]["snapshot_hash"].as_str().unwrap_or(""),
                    value["evidence"]["outcome"].as_str().unwrap_or(""),
                    value["evidence"]["task"]["prompt"].as_str().unwrap_or(""),
                    value["evidence"]["answer"].as_str().unwrap_or(""),
                    serde_json::to_string_pretty(&value["evidence"]["artifacts"])?,
                    serde_json::to_string_pretty(&value["evidence"]["task"]["rubric"])?,
                    run.join(&trial).join("frozen/trace.bt").display()
                );
                let scores: Vec<_> = value["evidence"]["task"]["rubric"]
                    .as_array()
                    .ok_or("missing rubric")?
                    .iter()
                    .map(|c| serde_json::json!({"criterion": c["id"], "score": null, "reason": ""}))
                    .collect();
                println!(
                    "\nReview template (fill every score and reason):\n{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"scores": scores, "summary": ""})
                    )?
                );
            }
        }
        EvalCommand::Review {
            run,
            trial,
            snapshot,
            reviewer,
            scores,
        } => {
            let grade: Grade = bt_eval::read_json(&scores)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&bt_eval::review(
                    &run, &trial, &snapshot, reviewer, grade
                )?)?
            );
        }
        EvalCommand::Report { runs, out } => {
            bt_eval::report(&runs, &out)?;
            println!("{}", out.display());
        }
        EvalCommand::Compare { run, json } => print_compare(bt_eval::compare(&run)?, json),
    }
    Ok(())
}
fn total(value: &serde_json::Value) -> String {
    value["scores"]
        .as_array()
        .map(|scores| {
            scores
                .iter()
                .map(|s| s["score"].as_u64().unwrap_or(0))
                .sum::<u64>()
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}
fn print_compare(value: serde_json::Value, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).expect("JSON value")
        );
        return;
    }
    println!("TRIAL\tMODEL\tSEED requested/effective\tSTATUS\tCHECKS\tSELF\tHUMAN REVIEW");
    if let Some(rows) = value["trials"].as_array() {
        for row in rows {
            let checks = row["checks"]
                .as_array()
                .map(|cs| {
                    format!(
                        "{}/{}",
                        cs.iter().filter(|c| c["passed"] == true).count(),
                        cs.len()
                    )
                })
                .unwrap_or_else(|| "—".into());
            println!(
                "{}\t{}:{}\t{}/{}\t{}\t{}\t{}\t{}",
                row["trial"]["id"].as_str().unwrap_or(""),
                row["trial"]["target"]["connection"].as_str().unwrap_or(""),
                row["trial"]["target"]["model"].as_str().unwrap_or(""),
                row["trial"]["requested_seed"],
                row["trial"]["effective_seed"],
                row["status"].as_str().unwrap_or(""),
                checks,
                total(&row["self_check"]),
                if row["human_reviewed"] == true {
                    "reviewed"
                } else {
                    "pending"
                }
            );
            if let Some(disagreements) = row["score_disagreements"].as_array() {
                for difference in disagreements {
                    println!(
                        "  REVIEW: {} scored {} for {}; exact check scored {}",
                        difference["assessor"].as_str().unwrap_or(""),
                        difference["assessment_score"],
                        difference["criterion"].as_str().unwrap_or(""),
                        difference["check_score"]
                    );
                }
            }
            if let Some(attempts) = row["unfinished_graders"].as_array() {
                for attempt in attempts {
                    println!(
                        "  unfinished grader {}: native session and intent retained",
                        attempt["id"].as_str().unwrap_or("")
                    );
                }
            }
            if let Some(assessments) = row["assessments"].as_array() {
                for a in assessments {
                    let actor = &a["assessor"];
                    let label = if actor["kind"] == "human" {
                        format!("human {}", actor["name"].as_str().unwrap_or(""))
                    } else {
                        format!(
                            "grader {}:{}",
                            actor["target"]["connection"].as_str().unwrap_or(""),
                            actor["target"]["model"].as_str().unwrap_or("")
                        )
                    };
                    println!(
                        "  {} {}: score {} {}",
                        label,
                        a["id"].as_str().unwrap_or(""),
                        total(&a["grade"]),
                        a["error"].as_str().unwrap_or("")
                    );
                }
            }
        }
    }
}
