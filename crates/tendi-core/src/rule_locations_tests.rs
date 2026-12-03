use super::*;
use crate::rules::merge_rules_by_target;
use std::{os::unix::fs::symlink, time::SystemTime};

struct LocationsFixture {
    root: PathBuf,
    ctx: ProviderContext,
    codex: PathBuf,
    claude: PathBuf,
    gemini: PathBuf,
}

impl LocationsFixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "tendi-rule-locations-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut ctx = ProviderContext::new(&root);
        ctx.home = Some(root.clone());
        Self {
            codex: root.join(".codex/AGENTS.md"),
            claude: root.join(".claude/CLAUDE.md"),
            gemini: root.join(".gemini/config/AGENTS.md"),
            root,
            ctx,
        }
    }

    fn write(&self, path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn scanned(&self, path: &Path) -> RuleRecord {
        let mut rules = Vec::new();
        let mut warnings = Vec::new();
        for provider in agent_providers() {
            provider.scan_rules(&self.ctx, &mut rules, &mut warnings);
        }
        assert!(warnings.is_empty(), "{warnings:?}");
        merge_rules_by_target(rules)
            .into_iter()
            .find(|rule| rule.resolved_path == path)
            .expect("rule should appear through a provider location")
    }
}

impl Drop for LocationsFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn adds_a_provider_link_and_rehomes_the_file_when_removing_its_original_location() {
    let fixture = LocationsFixture::new();
    fixture.write(&fixture.codex, "# instructions\n");
    fs::create_dir_all(fixture.gemini.parent().unwrap()).unwrap();
    symlink(&fixture.codex, &fixture.gemini).unwrap();

    let rule = fixture.scanned(&fixture.codex);
    let candidates = locations(&fixture.ctx, &rule).unwrap();
    assert!(candidates.iter().any(|location| {
        location.agent == AgentKind::Antigravity
            && location.path == fixture.gemini
            && location.state == RuleLocationState::Current
    }));
    assert!(candidates.iter().any(|location| {
        location.agent == AgentKind::Claude
            && location.path == fixture.claude
            && location.state == RuleLocationState::Available
    }));
    let result = update_locations(
        &fixture.ctx,
        &rule,
        std::slice::from_ref(&fixture.claude),
        &[],
    )
    .unwrap();
    assert_eq!(result, fixture.codex);
    assert_eq!(fs::read_link(&fixture.claude).unwrap(), fixture.codex);

    let rule = fixture.scanned(&fixture.codex);
    assert_eq!(
        rule.sources
            .iter()
            .map(|source| &source.path)
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );
    let next = update_locations(
        &fixture.ctx,
        &rule,
        &[],
        std::slice::from_ref(&fixture.codex),
    )
    .unwrap();
    assert!(!fixture.codex.exists());
    assert!(!fs::symlink_metadata(&next).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&next).unwrap(), "# instructions\n");
    for path in [&fixture.claude, &fixture.gemini] {
        assert_eq!(path.canonicalize().unwrap(), next);
    }
    let updated = fixture.scanned(&next);
    assert!(updated.has_source(&fixture.claude) && updated.has_source(&fixture.gemini));
    assert!(!updated.has_source(&fixture.codex));
}

#[test]
fn removes_an_intermediate_link_without_breaking_a_remaining_location() {
    let fixture = LocationsFixture::new();
    fixture.write(&fixture.codex, "# instructions\n");
    fs::create_dir_all(fixture.claude.parent().unwrap()).unwrap();
    fs::create_dir_all(fixture.gemini.parent().unwrap()).unwrap();
    symlink(&fixture.codex, &fixture.claude).unwrap();
    symlink(&fixture.claude, &fixture.gemini).unwrap();

    let rule = fixture.scanned(&fixture.codex);
    let next = update_locations(
        &fixture.ctx,
        &rule,
        &[],
        std::slice::from_ref(&fixture.claude),
    )
    .unwrap();
    assert_eq!(next, fixture.codex);
    assert!(!fixture.claude.exists());
    assert_eq!(fixture.gemini.canonicalize().unwrap(), next);
}

#[test]
fn rejects_occupied_locations_and_keeps_the_last_provider_entry() {
    let fixture = LocationsFixture::new();
    fixture.write(&fixture.codex, "# codex\n");
    fixture.write(&fixture.claude, "# claude\n");
    let override_path = fixture.codex.with_file_name("AGENTS.override.md");
    fixture.write(&override_path, "# override\n");

    let rule = fixture.scanned(&override_path);
    let candidates = locations(&fixture.ctx, &rule).unwrap();
    assert!(
        !candidates
            .iter()
            .any(|location| location.path == fixture.codex)
    );
    assert!(candidates.iter().any(|location| {
        location.path == fixture.claude && location.state == RuleLocationState::Occupied
    }));
    assert!(
        update_locations(
            &fixture.ctx,
            &rule,
            std::slice::from_ref(&fixture.claude),
            &[]
        )
        .is_err()
    );
    assert!(
        update_locations(
            &fixture.ctx,
            &rule,
            &[],
            std::slice::from_ref(&override_path)
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&fixture.claude).unwrap(), "# claude\n");
    assert_eq!(fs::read_to_string(&override_path).unwrap(), "# override\n");

    let moved = update_locations(
        &fixture.ctx,
        &rule,
        std::slice::from_ref(&fixture.gemini),
        std::slice::from_ref(&override_path),
    )
    .unwrap();
    assert_eq!(moved, fixture.gemini);
    assert_eq!(fs::read_to_string(&moved).unwrap(), "# override\n");
    assert_eq!(fs::read_to_string(&fixture.codex).unwrap(), "# codex\n");
    assert!(!override_path.exists());
}
