//! The keys that change the user's own lists on a tile (src/dr/ui/actions.ts): LIST puts it on "Min liste" (an
//! episode: its series), 0 on a tile of "Se videre" or "Min liste" removes it from that list (the first press asks,
//! a second within a few seconds removes). The work is DR's (a worker); the answer becomes a toast, and the
//! account tells every screen (`PersonalEvent::ListChanged`).

use crate::api::account::{self, Confirm, ListKey, remove_question};
use crate::api::auth::{now_ms, text};
use crate::api::catalog::{Item, UserList};
use crate::jobs::Pending;
use crate::marking::{self, Mark};
use crate::playstate;
use crate::session::{self, to_account, to_account_list};
use crate::ui::view::Ctx;

/// What LIST on `item` comes to before DR is asked
#[derive(Debug, PartialEq)]
pub enum ListPlan {
    /// Not something that goes on Min liste (a link, a channel, "Se alle"): the key does nothing
    Ignore,
    NeedLogin,
    Add,
}

pub fn plan_list_key(item: &Item, logged_in: bool) -> ListPlan {
    if !account::listable(&to_account(item), item.list.is_some()) {
        ListPlan::Ignore
    } else if !logged_in {
        ListPlan::NeedLogin
    } else {
        ListPlan::Add
    }
}

/// The question or the removal for 0 on `item` of a row that is `list` (None: not one of the user's lists)
#[derive(Debug, PartialEq)]
pub enum RemovePlan {
    Ignore,
    Ask(String),
    Remove,
}

pub fn plan_remove_key(item: &Item, list: Option<UserList>, confirm: &mut Confirm, now: i64) -> RemovePlan {
    let Some(list) = list.filter(|_| item.list.is_none()) else { return RemovePlan::Ignore };
    let list = to_account_list(list);
    if confirm.press(&format!("{} {}", list.name(), item.id), now) { RemovePlan::Remove } else { RemovePlan::Ask(remove_question(&item.title, list)) }
}

#[derive(Default)]
pub struct ListActions {
    adding: Vec<Pending<ListKey>>,
    removing: Vec<Pending<Result<String, String>>>,
    /// DR's answers to Markér som set / ikke set
    marking: Vec<Pending<Result<(), String>>>,
    confirm: Confirm,
}

impl ListActions {
    /// LIST pressed on `item`; false when it cannot go on Min liste (the key is then not used)
    pub fn list_key(&mut self, ctx: &mut Ctx, item: &Item) -> bool {
        let Some(s) = session::get() else { return false };
        match plan_list_key(item, s.auth.is_logged_in()) {
            ListPlan::Ignore => false,
            ListPlan::NeedLogin => {
                ctx.toast(text::LOGIN_FOR_LIST);
                true
            }
            ListPlan::Add => {
                let (account, item) = (s.account.clone(), to_account(item));
                self.adding.push(ctx.jobs.run(move |_| Ok(account.list_key(&item, false))));
                true
            }
        }
    }

    /// 0 pressed on `item` in a row of `list`; false when 0 means nothing there
    pub fn remove_key(&mut self, ctx: &mut Ctx, item: &Item, list: Option<UserList>) -> bool {
        if session::get().is_none() {
            return false;
        }
        match plan_remove_key(item, list, &mut self.confirm, now_ms()) {
            RemovePlan::Ignore => false,
            RemovePlan::Ask(question) => {
                ctx.toast(&question);
                true
            }
            RemovePlan::Remove => self.remove_now(ctx, item, list.unwrap_or(UserList::Bookmarks)),
        }
    }

    /// Takes `item` out of `list` without asking (the held-OK panel's "Fjern fra ...", actions.ts `removeFrom`)
    pub fn remove_now(&mut self, ctx: &mut Ctx, item: &Item, list: UserList) -> bool {
        let Some(s) = session::get() else { return false };
        let (account, item, list) = (s.account.clone(), to_account(item), to_account_list(list));
        self.removing.push(ctx.jobs.run(move |_| Ok(account.remove_key(list, &item))));
        true
    }

    /// The held-OK panel's Markér som set / ikke set on `items` (`title`: a title's name for the toast, None for a
    /// season). The mark is kept at once, so the page shows it now; DR is told on a worker when logged in, and a
    /// refusal there is put back and becomes a toast.
    pub fn mark(&mut self, ctx: &mut Ctx, items: &[Item], mark: Mark, title: Option<&str>) {
        let before = marking::apply(playstate::resume(), items, mark);
        ctx.toast(&marking::toast(title, mark));
        if let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) {
            let (account, items) = (s.account.clone(), items.to_vec());
            self.marking.push(ctx.jobs.run(move |net| Ok(marking::report(&account, playstate::resume(), &before, &items, mark, |i| marking::catalog_duration(net, i)))));
        }
    }

    /// Every frame: DR's answers become toasts
    pub fn update(&mut self, ctx: &mut Ctx) {
        let mut toasts = Vec::new();
        self.adding.retain_mut(|p| match p.poll() {
            Some(done) => {
                if let Ok(key) = done {
                    toasts.extend(key.toast());
                }
                false
            }
            None => true,
        });
        self.removing.retain_mut(|p| match p.poll() {
            Some(done) => {
                if let Ok(answer) = done {
                    toasts.push(answer.unwrap_or_else(|e| e));
                }
                false
            }
            None => true,
        });
        self.marking.retain_mut(|p| match p.poll() {
            Some(done) => {
                if let Ok(Err(e)) = done {
                    toasts.push(e);
                }
                false
            }
            None => true,
        });
        for t in toasts {
            ctx.toast(&t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str) -> Item {
        Item { id: "7".into(), kind: kind.into(), title: "Testprogram".into(), ..Default::default() }
    }

    #[test]
    fn list_key_plans() {
        assert_eq!(plan_list_key(&item("episode"), true), ListPlan::Add);
        assert_eq!(plan_list_key(&item("show"), false), ListPlan::NeedLogin);
        // Not a programme: links, channels, events, "Se alle"
        for kind in ["link", "channel", "event", "more"] {
            assert_eq!(plan_list_key(&item(kind), true), ListPlan::Ignore, "{kind}");
        }
        let all = Item { list: Some(Box::default()), ..item("program") };
        assert_eq!(plan_list_key(&all, true), ListPlan::Ignore);
    }

    #[test]
    fn zero_asks_then_removes_within_the_window() {
        let mut c = Confirm::default();
        let it = item("program");
        let ask = RemovePlan::Ask("Tryk 0 igen for at fjerne \"Testprogram\" fra Min liste".into());
        assert_eq!(plan_remove_key(&it, Some(UserList::Bookmarks), &mut c, 1000), ask);
        assert_eq!(plan_remove_key(&it, Some(UserList::Bookmarks), &mut c, 2000), RemovePlan::Remove);
        // Asked again after a removal; too late is a new question; another title or list is a new question
        assert_eq!(plan_remove_key(&it, Some(UserList::Bookmarks), &mut c, 2100), ask);
        assert_eq!(plan_remove_key(&it, Some(UserList::Bookmarks), &mut c, 2100 + 5000), ask);
        assert_eq!(plan_remove_key(&it, Some(UserList::Continue), &mut c, 7200), RemovePlan::Ask("Tryk 0 igen for at fjerne \"Testprogram\" fra Se videre".into()));
        // A row that is not the user's, or a "Se alle" tile: 0 means nothing
        assert_eq!(plan_remove_key(&it, None, &mut c, 0), RemovePlan::Ignore);
        let all = Item { list: Some(Box::default()), ..item("program") };
        assert_eq!(plan_remove_key(&all, Some(UserList::Bookmarks), &mut c, 0), RemovePlan::Ignore);
    }
}
