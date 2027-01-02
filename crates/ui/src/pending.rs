//! Rule changes the user made but has not applied yet, and the request list for "Apply".

use openwincache_protocol::{CacheMode, CacheRule, CacheRuleKind, EnginePolicy, IpcRequest, WorkloadProfile, MAX_DEFER_WRITE_SECS};

#[derive(Default, Debug)]
pub struct PendingRules {
    add: Vec<CacheRuleKind>,
    /// Kept with their contents: ids can be reassigned when the service restarts.
    remove: Vec<CacheRule>,
}

/// A line in the rules list. Rules that do not exist yet have negative ids.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub id: i32,
    pub kind: CacheRuleKind,
    pub enabled: bool,
    pub state: RowState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Active,
    Added,
    Removed,
}

/// Whether two rules mean the same thing (Windows paths and extensions ignore case).
fn same_rule(a: &CacheRuleKind, b: &CacheRuleKind) -> bool {
    let ext = |s: &str| s.trim().trim_start_matches('.').to_lowercase();
    let dir = |s: &str| s.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    match (a, b) {
        (CacheRuleKind::ExcludeExtension(x), CacheRuleKind::ExcludeExtension(y)) => ext(x) == ext(y),
        (CacheRuleKind::ExcludeFolder(x), CacheRuleKind::ExcludeFolder(y))
        | (CacheRuleKind::PinFolder(x), CacheRuleKind::PinFolder(y)) => dir(x) == dir(y),
        _ => false,
    }
}

impl PendingRules {
    pub fn len(&self) -> usize {
        self.add.len() + self.remove.len()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Returns false if the rule already exists. Re-adding a rule marked for removal keeps it.
    pub fn stage_add(&mut self, kind: CacheRuleKind, current: &[CacheRule]) -> bool {
        if let Some(i) = self.remove.iter().position(|r| same_rule(&r.kind, &kind)) {
            self.remove.remove(i);
            return true;
        }
        if self.add.iter().chain(current.iter().map(|r| &r.kind)).any(|k| same_rule(k, &kind)) {
            return false;
        }
        self.add.push(kind);
        true
    }

    /// The button on a row: drops a new rule, or marks/unmarks an existing one for removal.
    pub fn toggle(&mut self, row_id: i32, current: &[CacheRule]) {
        if row_id < 0 {
            let i = (-(row_id as i64) - 1) as usize;
            if i < self.add.len() {
                self.add.remove(i);
            }
        } else if let Some(i) = self.remove.iter().position(|r| r.id as i32 == row_id) {
            self.remove.remove(i);
        } else if let Some(r) = current.iter().find(|r| r.id as i32 == row_id) {
            self.remove.push(r.clone());
        }
    }

    /// Forgets removals of rules that are gone or whose id now belongs to another rule.
    pub fn sync(&mut self, current: &[CacheRule]) {
        self.remove.retain(|p| current.iter().any(|r| r.id == p.id && r.kind == p.kind));
    }

    /// Forgets a change the service confirmed.
    pub fn applied(&mut self, req: &IpcRequest) {
        match req {
            IpcRequest::AddRule(k) => self.add.retain(|a| a != k),
            IpcRequest::RemoveRule(id) => self.remove.retain(|r| r.id != *id),
            _ => {}
        }
    }

    pub fn rows(&self, current: &[CacheRule]) -> Vec<Row> {
        let existing = current.iter().map(|r| Row {
            id: r.id as i32,
            kind: r.kind.clone(),
            enabled: r.enabled,
            state: if self.remove.iter().any(|p| p.id == r.id) { RowState::Removed } else { RowState::Active },
        });
        let added = self.add.iter().enumerate().map(|(i, k)| Row {
            id: -(i as i32) - 1,
            kind: k.clone(),
            enabled: true,
            state: RowState::Added,
        });
        existing.chain(added).collect()
    }
}

/// The settings the fine-tuning controls can change, limited to what the controls can send.
fn tuning(p: &EnginePolicy) -> impl PartialEq {
    (
        p.sequential_bypass,
        p.sequential_threshold_kb.max(64),
        p.decay_interval_gb.max(1),
        p.readahead_blocks,
        p.probation_ratio_pct.clamp(1, 90),
        p.write_to_read_promotion,
        p.defer_write_secs.min(MAX_DEFER_WRITE_SECS),
    )
}

/// What is still pending when the fine-tuning controls show `shown`: the picked profile, and whether
/// the controls differ from it (or from the `active` settings if none is picked).
pub fn compare_tuning(
    shown: &EnginePolicy,
    picked: Option<WorkloadProfile>,
    active: Option<&EnginePolicy>,
) -> (Option<WorkloadProfile>, bool) {
    if picked.is_some_and(|p| tuning(shown) == tuning(&EnginePolicy::for_profile(p))) {
        (picked, false)
    } else if active.is_some_and(|a| tuning(shown) == tuning(a)) {
        (None, false)
    } else {
        (picked, true)
    }
}

/// Everything "Apply" has to send. The mode switch goes last: leaving write-back first saves all
/// pending writes, which can take minutes.
pub fn requests(
    profile: Option<WorkloadProfile>,
    policy: Option<EnginePolicy>,
    mode: Option<CacheMode>,
    rules: &PendingRules,
) -> Vec<IpcRequest> {
    let mut out = Vec::new();
    // Fine-tuned settings replace the whole policy, including a profile picked before.
    match (policy, profile) {
        (Some(p), _) => out.push(IpcRequest::SetPolicy(p)),
        (None, Some(p)) => out.push(IpcRequest::SetProfile(p)),
        (None, None) => {}
    }
    out.extend(rules.remove.iter().map(|r| IpcRequest::RemoveRule(r.id)));
    out.extend(rules.add.iter().cloned().map(IpcRequest::AddRule));
    out.extend(mode.map(IpcRequest::SetCacheMode));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(s: &str) -> CacheRuleKind {
        CacheRuleKind::ExcludeExtension(s.into())
    }
    fn rule(id: u64, kind: CacheRuleKind) -> CacheRule {
        CacheRule { id, kind, enabled: true }
    }

    #[test]
    fn staged_rules_show_up_and_can_be_undone() {
        let cur = [rule(1, ext("mkv")), rule(2, CacheRuleKind::PinFolder(r"D:\Games".into()))];
        let mut p = PendingRules::default();
        assert!(p.stage_add(ext("zip"), &cur));
        assert!(p.stage_add(ext("iso"), &cur));
        p.toggle(1, &cur);
        let states: Vec<_> = p.rows(&cur).iter().map(|r| (r.id, r.state)).collect();
        assert_eq!(
            states,
            [(1, RowState::Removed), (2, RowState::Active), (-1, RowState::Added), (-2, RowState::Added)]
        );
        p.toggle(-1, &cur);
        p.toggle(1, &cur);
        assert_eq!(requests(None, None, None, &p), [IpcRequest::AddRule(ext("iso"))]);
        p.toggle(-9, &cur);
        p.toggle(i32::MIN, &cur);
        p.toggle(99, &cur);
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn duplicates_are_refused_and_readding_undoes_a_removal() {
        let cur = [rule(1, ext("mkv")), rule(2, CacheRuleKind::PinFolder(r"D:\Games".into()))];
        let mut p = PendingRules::default();
        assert!(!p.stage_add(ext(" .MKV"), &cur));
        assert!(!p.stage_add(CacheRuleKind::PinFolder(r"d:/games\".into()), &cur));
        assert!(p.stage_add(CacheRuleKind::ExcludeFolder(r"D:\Games".into()), &cur), "other kind");
        p.toggle(1, &cur);
        assert!(p.stage_add(ext("mkv"), &cur));
        assert_eq!(p.rows(&cur)[0].state, RowState::Active);
    }

    #[test]
    fn fine_tuning_changed_back_is_not_pending() {
        use WorkloadProfile::*;
        // Saved settings that are no preset, with a value below what the controls can send.
        let saved = EnginePolicy { sequential_threshold_kb: 0, decay_interval_gb: 128, ..EnginePolicy::default() };
        let back = EnginePolicy { sequential_threshold_kb: 64, ..saved.clone() };
        assert_eq!(compare_tuning(&back, None, Some(&saved)), (None, false));

        let edits: [fn(&mut EnginePolicy); 7] = [
            |p| p.sequential_bypass ^= true,
            |p| p.sequential_threshold_kb = 1024,
            |p| p.decay_interval_gb = 32,
            |p| p.readahead_blocks += 1,
            |p| p.probation_ratio_pct = 20,
            |p| p.write_to_read_promotion ^= true,
            |p| p.defer_write_secs += 1,
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut shown = back.clone();
            edit(&mut shown);
            assert_eq!(compare_tuning(&shown, None, Some(&saved)), (None, true), "control {i}");
        }

        // On top of a picked profile: back to the profile keeps it, back to the saved settings drops it.
        let gaming = EnginePolicy::for_profile(GamingAndApps);
        let edited = EnginePolicy { readahead_blocks: 3, ..gaming.clone() };
        assert_eq!(compare_tuning(&edited, Some(GamingAndApps), Some(&saved)), (Some(GamingAndApps), true));
        assert_eq!(compare_tuning(&gaming, Some(GamingAndApps), Some(&saved)), (Some(GamingAndApps), false));
        assert_eq!(compare_tuning(&back, Some(GamingAndApps), Some(&saved)), (None, false));
        // Saved settings not known yet.
        assert_eq!(compare_tuning(&gaming, None, None), (None, true));
    }

    #[test]
    fn a_reused_id_never_removes_a_different_rule() {
        let mut p = PendingRules::default();
        p.toggle(1, &[rule(1, ext("mkv"))]);
        p.sync(&[rule(1, ext("mkv"))]);
        assert_eq!(p.len(), 1);
        p.sync(&[rule(1, ext("zip"))]);
        assert!(requests(None, None, None, &p).is_empty());
    }

    #[test]
    fn only_confirmed_changes_are_forgotten() {
        let cur = [rule(1, ext("mkv"))];
        let mut p = PendingRules::default();
        p.toggle(1, &cur);
        p.stage_add(ext("zip"), &cur);
        p.stage_add(ext("iso"), &cur);
        p.applied(&IpcRequest::AddRule(ext("zip")));
        assert_eq!(
            requests(None, None, None, &p),
            [IpcRequest::RemoveRule(1), IpcRequest::AddRule(ext("iso"))]
        );
    }

    #[test]
    fn apply_order_and_policy_precedence() {
        let mut p = PendingRules::default();
        p.stage_add(ext("zip"), &[]);
        let pol = EnginePolicy::for_profile(WorkloadProfile::MediaAndVideo);
        assert_eq!(
            requests(Some(WorkloadProfile::Balanced), Some(pol.clone()), Some(CacheMode::WriteThrough), &p),
            [
                IpcRequest::SetPolicy(pol),
                IpcRequest::AddRule(ext("zip")),
                IpcRequest::SetCacheMode(CacheMode::WriteThrough),
            ]
        );
        assert_eq!(
            requests(Some(WorkloadProfile::Balanced), None, None, &PendingRules::default()),
            [IpcRequest::SetProfile(WorkloadProfile::Balanced)]
        );
    }
}
