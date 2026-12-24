//! The validation: which loaded objects a sheet's `throwError`, `throwWarning` and `throwOther`
//! rules match. It reads the working copy and changes nothing.
use super::{Feature, Property, Sheet, matches_tests};
use rustgis_data::osm::model::{Action, Object, ObjectId, Snapshot};

/// How many findings are kept. The rest are counted.
const MAX_FINDINGS: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub message: String,
    pub id: ObjectId,
}

/// Findings by level, then message, then object.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Findings past the limit, which are not listed.
    pub more: usize,
}

pub(super) fn live(object: &Object) -> bool {
    object.metadata.visible != Some(false) && object.metadata.action != Some(Action::Delete)
}

impl Sheet {
    /// Whether the sheet has any rule to validate with.
    pub fn checks(&self) -> bool {
        self.0.iter().any(|rule| rule.properties.iter().any(|p| matches!(p, Property::Throw(..))))
    }

    /// Checks every loaded object. Zoom ranges are ignored and `:selected` matches nothing.
    /// `go` is asked now and then whether to carry on; `None` when it said no.
    pub fn validate(&self, data: &Snapshot, go: &dyn Fn() -> bool) -> Option<Report> {
        let rules: Vec<_> = self
            .0
            .iter()
            .filter_map(|rule| {
                let thrown: Vec<_> = rule
                    .properties
                    .iter()
                    .filter_map(|p| if let Property::Throw(level, text) = p { Some((*level, text)) } else { None })
                    .collect();
                (!thrown.is_empty()).then_some((&rule.selectors, thrown))
            })
            .collect();
        let mut report = Report::default();
        if rules.is_empty() {
            return Some(report);
        }
        for (i, object) in data.objects().enumerate() {
            if i % 1024 == 0 && !go() {
                return None;
            }
            if !live(object) {
                continue;
            }
            let feature = Feature::new(object, None, false);
            let parents = std::cell::LazyCell::new(|| feature.parents(data));
            for (selectors, thrown) in &rules {
                let hit = selectors.iter().any(|s| {
                    s.matches(&feature) && s.parent.as_ref().is_none_or(|tests| parents.iter().any(|parent| matches_tests(tests, parent)))
                });
                if !hit {
                    continue;
                }
                for &(level, message) in thrown {
                    if report.findings.len() < MAX_FINDINGS {
                        report.findings.push(Finding { level, message: message.clone(), id: object.id() });
                    } else {
                        report.more += 1;
                    }
                }
            }
        }
        report.findings.sort_by(|a, b| (a.level, &a.message, a.id).cmp(&(b.level, &b.message, b.id)));
        Some(report)
    }
}
