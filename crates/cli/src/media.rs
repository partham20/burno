//! `burno media`: human-readable medium report.

use crate::{medium, Res};
use burno_core::media::{DiscStatus, SessionState};
use burno_core::{Drive, ScsiTransport};
use std::io::Write;

pub fn gb(blocks: u64) -> String {
    format!("{:.2} GB", blocks as f64 * 2048.0 / 1e9)
}

fn x(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}x", v.round())
    } else {
        format!("{v:.1}x")
    }
}

pub fn media<T: ScsiTransport>(d: &mut Drive<T>, out: &mut dyn Write) -> Res {
    let r = d.media_report()?;
    writeln!(out, "Medium     {}", medium(r.profile))?;
    if let Some(di) = &r.disc {
        let st = match di.status {
            DiscStatus::Empty => "empty",
            DiscStatus::Appendable => "appendable",
            DiscStatus::Finalized => "finalized",
            DiscStatus::Other => "random-access",
        };
        let ss = match di.last_session_state {
            SessionState::Empty => "empty",
            SessionState::Incomplete => "incomplete",
            SessionState::Damaged => "damaged",
            SessionState::Complete => "complete",
        };
        writeln!(out, "Status     {st}{}", if di.erasable { ", erasable" } else { "" })?;
        writeln!(out, "Sessions   {} (last: {ss})", di.sessions)?;
    }
    if let Some(m) = &r.mid {
        writeln!(out, "Media ID   {m}{}", if m.is_mdisc() { "  (M-DISC)" } else { "" })?;
    }
    if let Some(p) = &r.physical {
        writeln!(out, "Book type  {}, {} layer(s)", p.book_name(), p.layers)?;
    }
    if let Some(l) = &r.layer {
        let how = if l.fixed { "set" } else { "maximum, not set yet" };
        writeln!(out, "Layer 0    {} blocks ({how})", l.l0)?;
    }
    if let Some(a) = &r.atip {
        writeln!(
            out,
            "ATIP       {}, lead-in {}, lead-out {} ({} sectors)",
            if a.rewritable { "CD-RW" } else { "CD-R" },
            a.lead_in_start,
            a.last_lead_out_start,
            a.capacity_sectors()
        )?;
    }
    if let Some(c) = &r.capacity {
        if c.blocks() > 1 || r.disc.as_ref().is_some_and(|d| d.status != DiscStatus::Empty) {
            writeln!(out, "Used       {} blocks ({})", c.blocks(), gb(c.blocks()))?;
        }
    }
    let free = r.free_blocks();
    if free > 0 {
        writeln!(out, "Free       {free} blocks ({})", gb(free))?;
    }
    let sp = r.speeds_x();
    if !sp.is_empty() {
        writeln!(out, "Speeds     {}", sp.iter().map(|v| x(*v)).collect::<Vec<_>>().join(" "))?;
    }
    if !r.tracks.is_empty() {
        writeln!(out, "\nTracks:\n  no  s  mode   start      size       state")?;
        for t in &r.tracks {
            let mode = if t.track_mode & 4 != 0 { "data" } else { "audio" };
            let state = match (t.blank, t.next_writable) {
                (true, _) => "blank".to_string(),
                (false, Some(n)) => format!("open, NWA {n}"),
                _ => "closed".to_string(),
            };
            writeln!(out, "  {:>2} {:>2}  {:<5} {:>9} {:>9}  {state}", t.track, t.session, mode, t.start, t.size)?;
        }
    }
    if let Some(toc) = &r.toc {
        writeln!(
            out,
            "\nTOC: tracks {}-{}, lead-out at {}",
            toc.first,
            toc.last,
            toc.lead_out().map(|v| v.to_string()).unwrap_or("?".into())
        )?;
    }
    Ok(())
}
