//! Renders the real interface with made-up sessions, for the images in the README.
//! `cargo test shots -- --ignored` writes assets/build/*.json, then `python assets/render.py` draws them.
use crate::model::*;
use crate::ui;
use ratatui::{Terminal, backend::TestBackend, style::Modifier};
use serde_json::{Value, json};

const NOW: u64 = 10_000_000;

fn tile(slot: usize, who: &str, folder: &str, status: Status, secs: u64, ram: u64, snippet: &str) -> TileView {
    TileView {
        slot,
        profile: format!("claude-{who}"),
        folder: folder.into(),
        status,
        wait: None,
        snippet: snippet.into(),
        since_ms: NOW - secs * 1000,
        ram_mb: Some(ram),
        ram_warn: ram > 2048,
        reload: false,
        maybe_answered: false,
    }
}

fn wait(mut t: TileView, kind: WaitKind) -> TileView {
    (t.status, t.wait) = (Status::Waiting, Some(kind));
    t
}

fn demo() -> GridView {
    use Status::*;
    let tiles = [
        tile(0, "work", "api", Busy, 14, 412, "Bash: cargo test --workspace"),
        wait(tile(1, "work", "web", Busy, 42, 388, "Bash: git push origin feature/checkout"), WaitKind::Permission),
        tile(2, "work", "mobile", Busy, 6, 455, "Edit: LoginScreen.kt"),
        tile(3, "work", "infra", Idle, 780, 365, "The staging plan is clean. Nothing to apply."),
        tile(4, "personal", "blog", Idle, 3900, 351, "Published the draft and fixed two broken links."),
        tile(5, "personal", "dotfiles", Busy, 3, 340, "Grep: alias"),
        wait(tile(6, "personal", "game", Busy, 180, 521, "Which levels should get the new enemy?"), WaitKind::Question),
        tile(7, "personal", "notes", Idle, 95, 338, "Sorted 48 notes into 6 folders."),
        tile(8, "oss", "parser", Busy, 128, 2310, "Agent: find every caller of parse_expr"),
        tile(9, "oss", "docs", Busy, 21, 402, "Write: getting-started.md"),
        tile(10, "oss", "cli", Error, 60, 377, "rate_limit: API Error: Rate limit reached"),
        tile(11, "oss", "bench", Idle, 300, 349, "The new allocator is 11% faster on the large set."),
    ];
    GridView { tiles: tiles.map(Some), total_ram_mb: Some(6608), now_ms: NOW, ..Default::default() }
}

fn dump(name: &str, w: u16, h: u16, view: &GridView) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| ui::draw(f, view)).unwrap();
    let buf = term.backend().buffer();
    let mut cells: Vec<Value> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let c = &buf[(x, y)];
            let m = c.modifier;
            cells.push(json!([
                x,
                y,
                c.symbol(),
                format!("{:?}", c.fg),
                format!("{:?}", c.bg),
                m.contains(Modifier::BOLD),
                m.contains(Modifier::DIM),
                m.contains(Modifier::REVERSED)
            ]));
        }
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/build");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.json")), json!({"w": w, "h": h, "cells": cells}).to_string()).unwrap();
}

#[test]
#[ignore]
fn render() {
    let (w, h) = (132, 28);
    dump("grid", w, h, &demo());

    let mut v = demo();
    v.tiles[11] = None;
    v.selected = 11;
    v.modal = Some(Modal::Spawn {
        profiles: ["claude-work", "claude-personal", "claude-oss"].map(String::from).to_vec(),
        selected: 2,
        folder: r"C:\code\bench".into(),
        editing_folder: true,
        error: None,
    });
    dump("new-session", w, h, &v);

    let mut v = demo();
    v.modal = Some(Modal::Help);
    dump("help", w, h, &v);

    // A short loop: sessions work, two start waiting, both get answered.
    for frame in 0..24u64 {
        let mut v = demo();
        for t in v.tiles.iter_mut().flatten() {
            t.since_ms -= frame * 1000;
        }
        let mut set = |slot: usize, from: u64, to: u64, busy: &str, after: &str| {
            let t = v.tiles[slot].as_mut().unwrap();
            if frame < from {
                (t.status, t.wait, t.snippet) = (Status::Busy, None, busy.into());
                t.since_ms = NOW - (9 + frame) * 1000;
            } else if frame < to {
                t.since_ms = NOW - (frame - from) * 1000;
            } else {
                (t.status, t.wait, t.snippet) = (Status::Busy, None, after.into());
                t.since_ms = NOW - (frame - to) * 1000;
            }
        };
        set(1, 5, 15, "Bash: npm run build", "Bash: git push origin feature/checkout");
        set(6, 9, 20, "Read: levels.json", "Edit: level_07.json");
        dump(&format!("frame-{frame:02}"), w, h, &v);
    }
}
