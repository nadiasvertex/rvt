//! The PRs and MRs whose comment threads wait on you, by project.

use crate::cache::Cache;
use crate::item::{ItemRef, ItemState};
use crate::refresh;
use crate::store::{Project, State};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waiting<'a> {
    pub project: &'a Project,
    pub item: &'a ItemRef,
    pub state: &'a ItemState,
}

/// The PRs and MRs of unfinished projects that may have threads waiting on you. Those known to
/// be merged or closed are left out.
pub fn candidates(projects: &[Project], cache: &Cache) -> Vec<ItemRef> {
    refresh::wanted(projects, None)
        .into_iter()
        .filter(|item| {
            item.is_review() && cache.items.get(&item.key()).is_none_or(|state| state.open)
        })
        .collect()
}

/// Each PR and MR with threads that wait on you, once for every unfinished project that holds it.
pub fn waiting<'a>(projects: &'a [Project], cache: &'a Cache) -> Vec<Waiting<'a>> {
    projects
        .iter()
        .filter(|project| project.state != State::Done)
        .flat_map(|project| project.refs().map(move |item| (project, item)))
        .filter(|(_, item)| item.is_review())
        .filter_map(|(project, item)| {
            let state = cache.items.get(&item.key())?;
            (state.open && state.replies_due > 0).then_some(Waiting {
                project,
                item,
                state,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Tone;
    use crate::store::testing::TempHome;
    use crate::{ops, store};

    fn mr() -> ItemRef {
        ItemRef::GitlabMr {
            project: "group/parser".into(),
            iid: 7,
        }
    }

    fn pr(id: u64) -> ItemRef {
        ItemRef::AdoPr { id }
    }

    fn project(name: &str, state: State, items: &[ItemRef]) {
        let mut project = store::create(name, None).unwrap();
        for item in items {
            ops::add_item(&project.slug, item.clone()).unwrap();
        }
        project = store::load(&project.slug).unwrap();
        project.state = state;
        store::save(&project).unwrap();
    }

    fn cache(items: &[(ItemRef, bool, usize)]) -> Cache {
        let mut cache = Cache::default();
        for (item, open, replies_due) in items {
            let mut state = ItemState::new(item.label(), "Active", Tone::Neutral);
            state.open = *open;
            state.replies_due = *replies_due;
            cache.items.insert(item.key(), state);
        }
        cache
    }

    #[test]
    fn lists_open_reviews_with_threads_due_in_each_unfinished_project() {
        let _home = TempHome::new("reviews-waiting");
        project("alpha", State::Live, &[pr(1), pr(2), pr(3), mr()]);
        project("beta", State::Frozen, &[pr(1), pr(4)]);
        project("gamma", State::Done, &[pr(1)]);
        let cache = cache(&[
            (pr(1), true, 2),
            (pr(2), true, 0),
            (pr(3), false, 1),
            (mr(), true, 1),
        ]);
        let projects = store::list();
        let found: Vec<(&str, String)> = waiting(&projects, &cache)
            .iter()
            .map(|w| (w.project.slug.as_str(), w.item.label()))
            .collect();
        assert_eq!(
            found,
            [
                ("alpha", "PR 1".to_string()),
                ("alpha", "parser!7".to_string()),
                ("beta", "PR 1".to_string()),
            ]
        );
    }

    #[test]
    fn candidates_are_reviews_of_unfinished_projects_not_known_to_be_closed() {
        let _home = TempHome::new("reviews-candidates");
        let work_item = ItemRef::WorkItem { id: 9 };
        project("alpha", State::Live, &[pr(1), pr(2), pr(3), work_item]);
        project("beta", State::Frozen, &[pr(1), mr()]);
        project("gamma", State::Done, &[pr(5)]);
        let cache = cache(&[(pr(1), true, 0), (pr(2), false, 0)]);
        assert_eq!(candidates(&store::list(), &cache), [pr(1), pr(3), mr()]);
    }
}
