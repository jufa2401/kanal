//! Min liste from the info panel (the TV's views/personal.rs `ListActions`): "Tilføj til Min liste" and "Fjern fra …"
//! ask DR on a worker; DR's answer becomes a toast and the account tells every screen (`PersonalEvent::ListChanged`).

use kanal_core::api::auth::text;
use kanal_core::api::catalog::{Item, UserList};
use kanal_core::jobs::{Jobs, Pending};
use kanal_core::marking::{self, Mark};
use kanal_core::playstate;
use kanal_core::session::{self, to_account, to_account_list};

/// What asking for a list change comes to
pub enum ListJob {
    /// Said at once (logged out)
    Toast(String),
    /// DR is asked; the toast comes when it answers
    Run(Pending<String>),
}

/// Put `item` (an episode: its series) on Min liste
pub fn add(jobs: &Jobs, item: &Item) -> ListJob {
    let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else { return ListJob::Toast(text::LOGIN_FOR_LIST.to_string()) };
    let (account, item) = (s.account.clone(), to_account(item));
    ListJob::Run(jobs.run(move |_| Ok(account.list_key(&item, false).toast().unwrap_or_default())))
}

/// Take `item` off Se videre or Min liste
pub fn remove(jobs: &Jobs, list: UserList, item: &Item) -> ListJob {
    let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else { return ListJob::Toast(text::LOGIN_FOR_LIST.to_string()) };
    let (account, item, list) = (s.account.clone(), to_account(item), to_account_list(list));
    ListJob::Run(jobs.run(move |_| Ok(account.remove_key(list, &item).unwrap_or_else(|e| e))))
}

/// Tells DR that `items` are seen / not seen (Markér ... in the panel): a worker whose answer is a toast, empty when DR
/// took it; what DR refused is put back as it was (`before`, from `marking::apply`). None when logged out: there is
/// nobody to tell, the mark is kept here only.
pub fn report_marks(jobs: &Jobs, before: marking::Before, items: &[Item], mark: Mark) -> Option<Pending<String>> {
    let s = session::get().filter(|s| s.auth.is_logged_in())?;
    let (account, items) = (s.account.clone(), items.to_vec());
    Some(jobs.run(move |net| Ok(marking::report(&account, playstate::resume(), &before, &items, mark, |i| marking::catalog_duration(net, i)).err().unwrap_or_default())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanal_core::net::Net;

    #[test]
    fn logged_out_says_so_at_once() {
        let jobs = Jobs::new(Net::new(), 1);
        let item = Item { id: "7".into(), kind: "episode".into(), title: "Testprogram".into(), ..Default::default() };
        assert!(matches!(add(&jobs, &item), ListJob::Toast(t) if t == text::LOGIN_FOR_LIST));
        assert!(matches!(remove(&jobs, UserList::Bookmarks, &item), ListJob::Toast(t) if t == text::LOGIN_FOR_LIST));
        // Marking seen logged out: nobody to tell
        assert!(report_marks(&jobs, marking::Before::default(), &[item], Mark::Seen).is_none());
    }
}
