use crate::model::{ComponentRecord, Inventory, InventoryDiff, LicenseChange, VersionChange};
use std::collections::{BTreeMap, BTreeSet};

pub fn compare_inventories(before: &Inventory, after: &Inventory) -> InventoryDiff {
    let before_by_id = before
        .components
        .iter()
        .map(|component| (component.component_id.as_str(), component))
        .collect::<BTreeMap<_, _>>();
    let after_by_id = after
        .components
        .iter()
        .map(|component| (component.component_id.as_str(), component))
        .collect::<BTreeMap<_, _>>();

    let mut added = after
        .components
        .iter()
        .filter(|component| !before_by_id.contains_key(component.component_id.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let mut removed = before
        .components
        .iter()
        .filter(|component| !after_by_id.contains_key(component.component_id.as_str()))
        .cloned()
        .collect::<Vec<_>>();

    let mut old_by_stable_identity = BTreeMap::<String, Vec<&ComponentRecord>>::new();
    let mut new_by_stable_identity = BTreeMap::<String, Vec<&ComponentRecord>>::new();
    for component in &before.components {
        old_by_stable_identity
            .entry(stable_identity(component))
            .or_default()
            .push(component);
    }
    for component in &after.components {
        new_by_stable_identity
            .entry(stable_identity(component))
            .or_default()
            .push(component);
    }

    let mut existing_missing = after
        .components
        .iter()
        .filter(|component| {
            before_by_id
                .get(component.component_id.as_str())
                .is_some_and(|previous| has_same_existing_gap(previous, component))
        })
        .map(|component| component.component_id.as_str())
        .collect::<BTreeSet<_>>();
    let mut version_changes = Vec::new();
    let mut license_changes = Vec::new();
    let mut consumed_added = BTreeSet::new();
    let mut consumed_removed = BTreeSet::new();
    for (identity, old_values) in &old_by_stable_identity {
        let Some(new_values) = new_by_stable_identity.get(identity) else {
            continue;
        };
        if old_values.len() == 1 && new_values.len() == 1 {
            let old = old_values[0];
            let new = new_values[0];
            if old.version != new.version {
                version_changes.push(VersionChange {
                    name: new.name.clone(),
                    from: old.version.clone().unwrap_or_else(|| "unknown".to_owned()),
                    to: new.version.clone().unwrap_or_else(|| "unknown".to_owned()),
                    source: new.origin.clone().or_else(|| old.origin.clone()),
                });
                consumed_added.insert(new.component_id.clone());
                consumed_removed.insert(old.component_id.clone());
                if has_same_existing_gap(old, new) {
                    existing_missing.insert(new.component_id.as_str());
                }
            }
            if old.declared_license_expression != new.declared_license_expression
                || old.license_status != new.license_status
            {
                license_changes.push(LicenseChange {
                    component_id: new.component_id.clone(),
                    name: new.name.clone(),
                    from: old.declared_license_expression.clone(),
                    to: new.declared_license_expression.clone(),
                });
            }
        }
    }
    added.retain(|component| !consumed_added.contains(&component.component_id));
    removed.retain(|component| !consumed_removed.contains(&component.component_id));

    let new_missing_license_conditions = after
        .components
        .iter()
        .filter(|component| {
            missing_license_evidence(component)
                && !existing_missing.contains(component.component_id.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();

    added.sort_by(component_order);
    removed.sort_by(component_order);
    version_changes.sort_by(|left, right| {
        (&left.name, &left.from, &left.to).cmp(&(&right.name, &right.from, &right.to))
    });
    license_changes.sort_by(|left, right| {
        (&left.name, &left.component_id).cmp(&(&right.name, &right.component_id))
    });

    InventoryDiff {
        added,
        removed,
        version_changes,
        license_changes,
        new_missing_license_conditions,
    }
}

fn has_same_existing_gap(before: &ComponentRecord, after: &ComponentRecord) -> bool {
    before.origin == after.origin
        && before.local_path == after.local_path
        && before.revision == after.revision
        && (before.version != after.version || before.checksum == after.checksum)
        && missing_license_evidence(before)
}

pub fn missing_license_evidence(component: &ComponentRecord) -> bool {
    component.declared_license_expression.is_none()
        && component.license_file_declared.is_none()
        && component.detected_license_files.is_empty()
}

fn stable_identity(component: &ComponentRecord) -> String {
    if let Some(purl) = &component.purl {
        let prefix = purl.split('@').next().unwrap_or(purl);
        return format!("{}|{}", component.package_type, prefix);
    }
    format!(
        "{}|{}|{}|{}",
        component.package_type,
        component.name,
        component.origin.as_deref().unwrap_or_default(),
        component.local_path.as_deref().unwrap_or_default()
    )
}

fn component_order(left: &ComponentRecord, right: &ComponentRecord) -> std::cmp::Ordering {
    (&left.name, &left.version, &left.component_id).cmp(&(
        &right.name,
        &right.version,
        &right.component_id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProjectRecord;

    fn component(version: &str, license: Option<&str>) -> ComponentRecord {
        let purl = format!("pkg:cargo/example@{version}");
        ComponentRecord {
            component_id: purl.clone(),
            name: "example".to_owned(),
            package_type: "cargo".to_owned(),
            version: Some(version.to_owned()),
            revision: None,
            origin: Some("https://registry.example.org/index".to_owned()),
            local_path: None,
            purl: Some(purl),
            checksum: None,
            declared_license_expression: license.map(str::to_owned),
            raw_license_metadata: None,
            license_status: if license.is_some() {
                "declared"
            } else {
                "unknown"
            }
            .to_owned(),
            license_file_declared: None,
            detected_license_files: Vec::new(),
            notice_files: Vec::new(),
            directness: "direct".to_owned(),
            scopes: Vec::new(),
            dependencies: Vec::new(),
            vendored: false,
            review_status: "unreviewed".to_owned(),
            review_recorded: false,
            evidence: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    fn inventory(components: Vec<ComponentRecord>) -> Inventory {
        Inventory {
            schema_version: 1,
            project: ProjectRecord {
                name: "example".to_owned(),
                version: "1".to_owned(),
                declared_license_expression: None,
            },
            repository_revision: None,
            components,
            model_assets: Vec::new(),
            findings: Vec::new(),
        }
    }

    #[test]
    fn a_unique_version_change_keeps_an_existing_missing_evidence_condition() {
        let mut old = component("1.0.0", None);
        old.checksum = Some("a".repeat(64));
        let mut updated = component("2.0.0", None);
        updated.checksum = Some("b".repeat(64));
        let before = inventory(vec![old]);
        let after = inventory(vec![updated]);

        let diff = compare_inventories(&before, &after);

        assert_eq!(diff.version_changes.len(), 1);
        assert!(diff.new_missing_license_conditions.is_empty());
    }

    #[test]
    fn a_unique_version_change_reports_when_license_evidence_disappears() {
        let before = inventory(vec![component("1.0.0", Some("MIT"))]);
        let after = inventory(vec![component("2.0.0", None)]);

        let diff = compare_inventories(&before, &after);

        assert_eq!(diff.version_changes.len(), 1);
        assert_eq!(diff.new_missing_license_conditions, after.components);
    }

    #[test]
    fn a_changed_source_reports_its_own_missing_evidence() {
        let before = inventory(vec![component("1.0.0", None)]);
        let findings = ["1.0.0", "2.0.0"].map(|version| {
            let mut changed_source = component(version, None);
            changed_source.origin = Some("https://mirror.example.org/index".to_owned());
            let after = inventory(vec![changed_source]);

            compare_inventories(&before, &after)
                .new_missing_license_conditions
                .len()
        });

        assert_eq!(findings, [1, 1]);
    }

    #[test]
    fn changing_a_source_pin_revision_reports_new_missing_evidence() {
        let mut old = component("1.0.0", None);
        old.package_type = "pinned-source".to_owned();
        old.revision = Some("a".repeat(40));
        let mut changed = old.clone();
        changed.revision = Some("b".repeat(40));
        let before = inventory(vec![old]);
        let after = inventory(vec![changed]);

        let diff = compare_inventories(&before, &after);

        assert_eq!(diff.new_missing_license_conditions, after.components);
    }

    #[test]
    fn a_changed_checksum_at_the_same_version_reports_new_missing_evidence() {
        let mut old = component("1.0.0", None);
        old.checksum = Some("a".repeat(64));
        let mut changed = old.clone();
        changed.checksum = Some("b".repeat(64));
        let before = inventory(vec![old]);
        let after = inventory(vec![changed]);

        let diff = compare_inventories(&before, &after);

        assert_eq!(diff.new_missing_license_conditions, after.components);
    }

    #[test]
    fn adding_another_version_reports_its_own_missing_evidence() {
        let existing = component("1.0.0", None);
        let added = component("2.0.0", None);
        let before = inventory(vec![existing.clone()]);
        let after = inventory(vec![existing, added.clone()]);

        let diff = compare_inventories(&before, &after);

        assert!(diff.version_changes.is_empty());
        assert_eq!(diff.new_missing_license_conditions, vec![added]);
    }
}
