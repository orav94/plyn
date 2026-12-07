//! **Every surface that draws an episode's still or synopsis asks the shared Hide spoilers path**
//! (`plx_ui::spoiler`), and none decides for itself. Source checks over the screens tree and the
//! player widgets: a new surface that builds an `Art::Still` by hand, or draws a strip still or the
//! Up Next still without the guard, fails here before it ships a spoiler.
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        if p.is_dir() { walk(&p, out); } else if p.extension().is_some_and(|e| e == "rs") { out.push(p); }
    }
}

/// A file's production text: test files are skipped whole, and every inline test module in a file
/// (`#[cfg(test)] mod name { .. }`) is removed. Comment lines are dropped.
fn production(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_string_lossy().into_owned();
    if name.contains("_tests") || name == "tests.rs" || name.contains("harness") { return None; }
    let text = std::fs::read_to_string(file).ok()?;
    // Every INLINE test module (`#[cfg(test)]` then `mod name {` ... its matching `}`) is removed; a
    // `mod name;` declaration is left (its file is skipped by name, or is production).
    let mut kept = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(i) = rest.find("#[cfg(test)]\n") {
        let after = &rest[i + "#[cfg(test)]\n".len()..];
        let head = after.lines().next().unwrap_or("").trim();
        let inline = (head.starts_with("mod ") || head.starts_with("pub(crate) mod ")) && head.ends_with('{');
        if !inline {
            kept.push_str(&rest[..i + 1]);
            rest = &rest[i + 1..];
            continue;
        }
        kept.push_str(&rest[..i]);
        let open = after.find('{').unwrap_or(0);
        let mut depth = 0usize;
        let mut end = after.len();
        for (k, c) in after[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => { depth -= 1; if depth == 0 { end = open + k + 1; break; } }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    kept.push_str(rest);
    Some(kept.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n"))
}

fn crate_src(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

/// The ONE builder of a landscape tile from a catalog row is `tile_facts::still`: no screen spells
/// `Art::Still(` itself, so none can hand the shared art path a tile without the page's guard.
#[test]
fn only_the_tile_facts_builder_makes_an_episode_still_tile() {
    let mut files = Vec::new();
    walk(&crate_src("src"), &mut files);
    assert!(files.len() > 20, "the walk found the screens tree");
    let mut offenders = Vec::new();
    for file in files {
        if file.ends_with("registry/tile_facts.rs") { continue; }
        let Some(text) = production(&file) else { continue };
        for line in text.lines().filter(|l| l.contains("Art::Still(")) {
            offenders.push(format!("{}: {}", file.display(), line.trim()));
        }
    }
    assert!(offenders.is_empty(), "build a still tile with `tile_facts::still(facts, guard)`: {offenders:#?}");
}

/// The surfaces that draw a still or a synopsis from a path or a loaded item, each through the shared
/// path: the strip (`still_art`, `summary_of`), the episode page and About (`page_summary`), the
/// backdrop (`hides_art`), the player's Up Next and Info (`still_art`, the veiled request).
#[test]
fn every_path_drawn_still_and_synopsis_asks_the_guard() {
    let read = |rel: &str| production(&crate_src(rel)).unwrap_or_else(|| panic!("{rel} is readable"));
    let strip = read("src/detail/episodes.rs");
    assert!(strip.contains("guard.still_art(") && !strip.contains("draw_card_peaked("), "the strip's still goes through `Guard::still_art`");
    assert!(!strip.contains("&ep.summary") || strip.matches("&ep.summary").count() == 1,
        "the strip reads the synopsis only through `summary_of`");
    let detail = read("src/detail/mod.rs");
    assert!(detail.contains("guard.hides_art(") && detail.contains("page_summary(") && detail.contains("summary_of(ep, guard)"),
        "the episode page, its backdrop and a show's next-episode blurb ask the guard");
    let about = read("src/detail/about.rs");
    assert!(!about.contains("synopsis(&d.summary"), "the About card reads `page_summary`");
    let sheet = read("src/about_panel.rs");
    assert!(sheet.contains("page_summary(") && !sheet.contains("(d.summary.as_str()"), "the About sheet reads `page_summary`");
    let up_next = std::fs::read_to_string(crate_src("../appkit/src/up_next.rs")).unwrap();
    assert!(up_next.contains("spoilers.still_art(") && !up_next.contains("draw_card("), "the Up Next still asks the guard");
    let info = std::fs::read_to_string(crate_src("../appkit/src/info_panel.rs")).unwrap();
    assert!(info.contains("guard.summary(") && info.contains("guard.hides_art("), "the Info section asks the guard");
    let sections = std::fs::read_to_string(crate_src("../appkit/src/player_hud/sections.rs")).unwrap();
    assert!(sections.contains("Derive::SPOILER") && !sections.contains("info_content(f.meta)"), "the Info still is requested veiled");
}

/// Every page that draws an episode tile holds the guard from the frame's inputs and repaints when it
/// moves (`registry::moved`), as it does for the Under posters policy.
#[test]
fn every_page_that_draws_episode_tiles_holds_the_guard() {
    for rel in ["src/home/mod.rs", "src/library/mod.rs", "src/library/recommended.rs", "src/search/mod.rs",
        "src/collection.rs", "src/detail/mod.rs"] {
        let text = production(&crate_src(rel)).unwrap();
        assert!(text.contains("moved(&mut self.spoilers") || text.contains("moved(&mut self.page.spoilers"),
            "{rel} compares its held guard at the head of `step`");
        assert!(text.contains("spoiler_guard("), "{rel} reads the guard from its captured inputs");
    }
}
