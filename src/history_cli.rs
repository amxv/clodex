//! `clodex history`: read durable activity whether or not clodex is running.

use anyhow::{Result, bail};

use crate::duration::format_utc;
use crate::events::Invocation;
use crate::history::{History, Query};
use crate::paths::Paths;
use crate::recorder::truncate_chars;

pub struct HistoryArgs {
    pub last: usize,
    pub conversation: Option<String>,
    pub id: Option<String>,
    pub runs: bool,
    pub json: bool,
}

pub fn run(paths: &Paths, args: HistoryArgs) -> Result<()> {
    let db = paths.history_db();
    if !db.exists() {
        println!("No history yet.");
        return Ok(());
    }
    let history = History::open(&db)?;
    if args.runs {
        let runs = history.runtimes(args.last)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&runs)?);
            return Ok(());
        }
        for run in runs {
            println!(
                "{}  {}  started {}  {}  {}",
                run.id,
                run.start_dir,
                format_utc(run.started_at),
                run.stopped_at.map_or_else(
                    || "running".to_owned(),
                    |t| format!("stopped {}", format_utc(t))
                ),
                run.stop_reason.unwrap_or_default()
            );
        }
        return Ok(());
    }
    if let Some(id) = args.id {
        let found = match id.parse::<i64>() {
            Ok(seq) => history.get_by_seq(seq)?,
            Err(_) => history.get(&id)?,
        };
        let Some(invocation) = found else {
            bail!("no invocation with id {id}");
        };
        let output = Some(history.output_text(invocation.seq)?);
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"invocation": invocation, "output": output})
                )?
            );
            return Ok(());
        }
        print_line(&invocation);
        if let Some(cwd) = &invocation.cwd {
            println!("cwd: {cwd}");
        }
        println!(
            "input: {}",
            serde_json::to_string_pretty(&invocation.input)?
        );
        if let Some(result) = &invocation.result {
            println!("result:\n{result}");
        }
        if let Some(diff) = &invocation.diff {
            println!("diff:\n{diff}");
        }
        if let Some(output) = output.filter(|o| !o.is_empty()) {
            println!("output:\n{output}");
        }
        return Ok(());
    }
    let mut list = history.list(&Query {
        before: None,
        limit: args.last.max(1),
        conversation: args.conversation,
        runtime_id: None,
    })?;
    list.reverse();
    if args.json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!("No activity recorded.");
    }
    for invocation in &list {
        print_line(invocation);
    }
    Ok(())
}

fn print_line(inv: &Invocation) {
    let duration = inv
        .finished_at
        .map(|f| format!("{:.1}s", (f - inv.started_at) as f64 / 1000.0))
        .unwrap_or_else(|| "-".into());
    let exit = inv
        .exit_code
        .map(|c| format!(" exit {c}"))
        .unwrap_or_default();
    println!(
        "{}  {:>5}  [{} {:<6}] {:<8} {:<10} {:>6}{}  {}",
        format_utc(inv.started_at),
        inv.seq,
        inv.conversation,
        inv.app.as_str(),
        inv.tool,
        inv.status.as_str(),
        duration,
        exit,
        truncate_chars(&inv.summary.replace('\n', " ⏎ "), 100)
    );
}
