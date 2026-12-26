//! Console formatting; never writes raw analyzer errors or target source text.
use codeatlas_application::publish::PublishedAnalysis;
use codeatlas_application::{Progress, ProgressReporter};
use std::io::{self, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct ConsoleProgress(Mutex<Option<Instant>>);
impl ProgressReporter for ConsoleProgress {
    fn report(&self, value: Progress) {
        let Ok(mut last) = self.0.try_lock() else {
            return;
        };
        if last.is_some_and(|time| time.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
        let _ = writeln!(
            io::stderr().lock(),
            "{}: {}",
            value.phase.as_str(),
            value.done
        );
    }
}

pub fn present(value: &PublishedAnalysis, json: bool) {
    present_to(
        value,
        json,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
}

pub fn message(text: &str, error: bool) {
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let (primary, secondary): (&mut dyn Write, &mut dyn Write) = if error {
        (&mut err, &mut out)
    } else {
        (&mut out, &mut err)
    };
    if writeln!(primary, "{text}").is_err() {
        let _ = writeln!(secondary, "{text}");
    }
}

fn present_to(value: &PublishedAnalysis, json: bool, out: &mut dyn Write, err: &mut dyn Write) {
    let result = codeatlas_protocol::publication::result(value);
    let printed = if json {
        serde_json::to_writer(&mut *out, &result)
            .map_err(io::Error::other)
            .and_then(|()| writeln!(out))
    } else {
        human(value, result.diagnostics_truncated, out)
    };
    if printed.is_err() {
        let _ = writeln!(
            err,
            "Snapshot saved, but result output could not be written."
        );
    }
    let mut diagnostics_available = true;
    for d in &result.diagnostics {
        diagnostics_available &= writeln!(
            err,
            "{} {:?}: {}",
            d.code,
            d.location.as_ref().map(|l| &l.path),
            d.message
        )
        .is_ok();
    }
    diagnostics_available &= writeln!(err,
        "Metadata limitation: commit/dirty state and full compiler-input freshness cannot be checked. Raw diagnostic details withheld for privacy."
    ).is_ok();
    if result.diagnostics_truncated {
        diagnostics_available &= writeln!(
            err,
            "Diagnostics truncated at 1000 in output; all diagnostics retained in SQLite."
        )
        .is_ok();
    }
    // JSON already contains the diagnostics. Never corrupt it with a text fallback.
    if !diagnostics_available && !json && printed.is_ok() {
        let _ = writeln!(
            out,
            "Some diagnostic output could not be written; the complete snapshot remains saved."
        );
    }
}

fn human(value: &PublishedAnalysis, truncated: bool, out: &mut dyn Write) -> io::Result<()> {
    let s = &value.info.stats;
    writeln!(out, "Saved complete snapshot {}", value.info.snapshot_id)?;
    writeln!(
        out,
        "{} files, {} nodes, {} edges, {} unresolved edges, {} diagnostics",
        s.files, s.nodes, s.edges, s.unresolved_edges, s.diagnostics
    )?;
    writeln!(
        out,
        "Engine degradation: {}",
        if value.degraded {
            "YES (CA2001/CA3001); inspect limitations below"
        } else {
            "none reported"
        }
    )?;
    writeln!(
        out,
        "Complete means publication finished; diagnostics and unresolved relationships remain limitations."
    )?;
    writeln!(
        out,
        "Git commit/dirty state unknown. Freshness covers scanned source and requested settings only."
    )?;
    if truncated {
        writeln!(
            out,
            "Inline diagnostics limited to 1000; SQLite retains all diagnostics."
        )?;
    }
    Ok(())
}
