use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use chrono::Local;
use csclient_community::{self as data, News, Ranking, Source};
use csclient_core::paths::AppPaths;
use csclient_store::STORE_FILE;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use tokio::runtime::Handle;
use windows::{
    Win32::{
        Foundation::HWND,
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{IsIconic, IsWindowVisible, SW_SHOWNORMAL},
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::ui::{
    Article, ArticleBlock, ArticleBlockKind, Community, CommunityState, Login, MainWindow, Nav,
    NewsCategory, NewsItem, NewsPeriod, RankingItem, RankingRegion, Screen, TeamItem, TeamSort,
};

struct Controller {
    ui: Weak<MainWindow>,
    runtime: Handle,
    source: Arc<Source>,
    news: RefCell<Vec<News>>,
    teams: RefCell<Option<Ranking>>,
    article_id: RefCell<Option<SharedString>>,
    ranking_request: Revision,
}

#[derive(Default)]
struct Revision(Cell<u64>);

impl Revision {
    fn next(&self) -> u64 {
        let next = self.0.get().wrapping_add(1);
        self.0.set(next);
        next
    }

    fn is_current(&self, request: u64) -> bool {
        self.0.get() == request
    }
}

pub fn connect(ui: &MainWindow, paths: &AppPaths, runtime: &Handle) {
    let controller = Rc::new(Controller {
        ui: ui.as_weak(),
        runtime: runtime.clone(),
        source: Arc::new(Source::new(paths.user_data.join(STORE_FILE))),
        news: RefCell::default(),
        teams: RefCell::default(),
        article_id: RefCell::default(),
        ranking_request: Revision::default(),
    });

    let model = ui.global::<Community>();
    let c = controller.clone();
    model.on_open_news(move || c.load_news(false));
    let c = controller.clone();
    model.on_refresh_news(move || c.load_news(true));
    let c = controller.clone();
    model.on_open_ranking(move || c.load_ranking(false, false));
    let c = controller.clone();
    model.on_refresh_ranking(move || c.load_ranking(false, true));
    let c = controller.clone();
    model.on_open_teams(move || c.load_ranking(true, false));

    let c = controller.clone();
    model.on_set_news_category(move |category| {
        if let Some(ui) = c.ui.upgrade() {
            let model = ui.global::<Community>();
            model.set_news_category(category);
            c.render_news(&model);
        }
    });
    let c = controller.clone();
    model.on_set_news_period(move |period| {
        if let Some(ui) = c.ui.upgrade() {
            let model = ui.global::<Community>();
            model.set_news_period(period);
            c.render_news(&model);
        }
    });
    let c = controller.clone();
    model.on_set_region(move |region| {
        if let Some(ui) = c.ui.upgrade() {
            let model = ui.global::<Community>();
            if model.get_region() == region {
                return;
            }
            c.ranking_request.next();
            model.set_region(region);
            model.set_ranking(rows([]));
            model.set_ranking_date("".into());
            model.set_ranking_stale(false);
            model.set_ranking_state(CommunityState::Idle);
            if ui.global::<Nav>().get_current() == Screen::Ranking {
                c.load_ranking(false, false);
            }
        }
    });
    let c = controller.clone();
    model.on_set_team_sort(move |sort| {
        if let Some(ui) = c.ui.upgrade() {
            let model = ui.global::<Community>();
            model.set_team_sort(sort);
            model.set_team_page(1);
            c.render_teams(&model);
        }
    });
    let c = controller.clone();
    model.on_set_team_page(move |page| {
        if let Some(ui) = c.ui.upgrade() {
            let model = ui.global::<Community>();
            model.set_team_page(page.max(1));
            c.render_teams(&model);
        }
    });
    let c = controller.clone();
    model.on_open_article(move |id| {
        if let Some(ui) = c.ui.upgrade() {
            c.show_article(&ui.global::<Community>(), id);
        }
    });
    let c = controller.clone();
    model.on_close_article(move || {
        c.article_id.replace(None);
        if let Some(ui) = c.ui.upgrade() {
            ui.global::<Community>().set_article(Article::default());
        }
    });
    let c = controller.clone();
    model.on_open_article_in_browser(move || {
        let id = c.article_id.borrow();
        if let Some(id) = id.as_ref()
            && let Some(item) = c.news.borrow().iter().find(|item| item.id == id.as_str())
            && let Some(url) = data::article_url(&item.url)
        {
            open_url(url.as_str());
        }
    });

    let weak = ui.as_weak();
    ui.on_community_screen_opened(move |screen| {
        if let Some(ui) = weak.upgrade()
            && !ui.global::<Login>().get_presented()
            && visible(ui.window())
        {
            let model = ui.global::<Community>();
            match screen {
                Screen::Home | Screen::News => model.invoke_open_news(),
                Screen::Ranking => model.invoke_open_ranking(),
                Screen::Teams => model.invoke_open_teams(),
                _ => (),
            }
        }
    });
}

impl Controller {
    fn load_news(self: &Rc<Self>, refresh: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let model = ui.global::<Community>();
        if model.get_news_state() == CommunityState::Loading {
            return;
        }
        model.set_news_state(CommunityState::Loading);
        let source = self.source.clone();
        let task = self
            .runtime
            .spawn(async move { source.news(refresh).await });
        let c = self.clone();
        if slint::spawn_local(async move {
            let result = task.await;
            let Some(ui) = c.ui.upgrade() else { return };
            let model = ui.global::<Community>();
            match result {
                Ok(Ok(data)) => {
                    c.news.replace(data.value);
                    model.set_news_stale(data.stale);
                    model.set_news_state(CommunityState::Ready);
                    c.render_news(&model);
                    let article = c.article_id.borrow().clone();
                    if let Some(id) = article {
                        c.show_article(&model, id);
                    }
                }
                _ => {
                    c.news.borrow_mut().clear();
                    c.article_id.replace(None);
                    model.set_article(Article::default());
                    model.set_news(rows([]));
                    model.set_news_stale(false);
                    model.set_news_state(CommunityState::Error);
                }
            }
        })
        .is_err()
        {
            model.set_news_state(CommunityState::Error);
        }
    }

    fn render_news(&self, model: &Community<'_>) {
        if !matches!(
            model.get_news_state(),
            CommunityState::Ready | CommunityState::Empty
        ) {
            return;
        }
        let category = match model.get_news_category() {
            NewsCategory::All => data::Category::All,
            NewsCategory::Community => data::Category::Community,
            NewsCategory::Updates => data::Category::Updates,
        };
        let period = match model.get_news_period() {
            NewsPeriod::Recent => data::Period::Recent,
            NewsPeriod::Today => data::Period::Today,
            NewsPeriod::Week => data::Period::Week,
            NewsPeriod::Month => data::Period::Month,
            NewsPeriod::Oldest => data::Period::Oldest,
        };
        let now = Local::now();
        let news = self.news.borrow();
        let filtered = data::filter_news(&news, category, period, &now);
        model.set_news_state(list_state(filtered.len()));
        model.set_news(rows(filtered.into_iter().map(|index| {
            let item = &news[index];
            NewsItem {
                id: item.id.as_str().into(),
                title: item.title.as_str().into(),
                summary: item.summary.as_str().into(),
                category: match item.category {
                    data::Category::Updates => NewsCategory::Updates,
                    _ => NewsCategory::Community,
                },
                date_label: data::date_label(item.timestamp, &now).into(),
            }
        })));
    }

    fn show_article(&self, model: &Community<'_>, id: SharedString) {
        let news = self.news.borrow();
        if let Some(item) = news.iter().find(|item| item.id == id.as_str()) {
            model.set_article(Article {
                title: item.title.as_str().into(),
                date_label: data::date_label(item.timestamp, &Local::now()).into(),
                blocks: rows(item.blocks.iter().map(|block| ArticleBlock {
                    kind: match block.kind {
                        data::BlockKind::Heading => ArticleBlockKind::Heading,
                        data::BlockKind::Paragraph => ArticleBlockKind::Paragraph,
                        data::BlockKind::ListItem => ArticleBlockKind::ListItem,
                    },
                    text: block.text.as_str().into(),
                })),
            });
            self.article_id.replace(Some(id));
        } else {
            model.set_article(Article::default());
            self.article_id.replace(None);
        }
    }

    fn load_ranking(self: &Rc<Self>, teams: bool, refresh: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let model = ui.global::<Community>();
        let (region, request) = if teams {
            if model.get_teams_state() == CommunityState::Loading {
                return;
            }
            model.set_teams_state(CommunityState::Loading);
            (data::Region::Global, None)
        } else {
            if model.get_ranking_state() == CommunityState::Loading {
                return;
            }
            let region = match model.get_region() {
                RankingRegion::Global => data::Region::Global,
                RankingRegion::Europe => data::Region::Europe,
                RankingRegion::Americas => data::Region::Americas,
                RankingRegion::Asia => data::Region::Asia,
            };
            model.set_ranking_state(CommunityState::Loading);
            (region, Some(self.ranking_request.next()))
        };

        let source = self.source.clone();
        let task = self
            .runtime
            .spawn(async move { source.ranking(region, refresh).await });
        let c = self.clone();
        if slint::spawn_local(async move {
            let result = task.await;
            let Some(ui) = c.ui.upgrade() else { return };
            let model = ui.global::<Community>();
            if let Some(request) = request {
                if c.ranking_request.is_current(request) {
                    match result {
                        Ok(Ok(data)) => render_ranking(&model, data),
                        _ => {
                            model.set_ranking(rows([]));
                            model.set_ranking_date("".into());
                            model.set_ranking_stale(false);
                            model.set_ranking_state(CommunityState::Error);
                        }
                    }
                }
            } else {
                match result {
                    Ok(Ok(data)) => {
                        c.teams.replace(Some(data.value));
                        model.set_teams_stale(data.stale);
                        model.set_teams_state(CommunityState::Ready);
                        c.render_teams(&model);
                    }
                    _ => {
                        c.teams.replace(None);
                        model.set_teams(rows([]));
                        model.set_team_page(1);
                        model.set_team_pages(0);
                        model.set_teams_stale(false);
                        model.set_teams_state(CommunityState::Error);
                    }
                }
            }
        })
        .is_err()
        {
            if teams {
                model.set_teams_state(CommunityState::Error);
            } else {
                model.set_ranking_state(CommunityState::Error);
            }
        }
    }

    fn render_teams(&self, model: &Community<'_>) {
        let data = self.teams.borrow();
        let Some(ranking) = data.as_ref() else { return };
        let sort = match model.get_team_sort() {
            TeamSort::Ranking => data::TeamSort::Ranking,
            TeamSort::Name => data::TeamSort::Name,
        };
        let (teams, page, pages) =
            data::paginate(&ranking.teams, sort, model.get_team_page().max(1) as usize);
        if model.get_teams_state() != CommunityState::Loading {
            model.set_teams_state(list_state(teams.len()));
        }
        model.set_team_page(page as i32);
        model.set_team_pages(pages as i32);
        model.set_teams(rows(teams.into_iter().map(|team| TeamItem {
            position: team.position,
            team: team.team.as_str().into(),
            players: players(team),
            points: team.points,
        })));
    }
}

fn render_ranking(model: &Community<'_>, cached: data::Cached<Ranking>) {
    model.set_ranking_date(cached.value.date.as_str().into());
    model.set_ranking_stale(cached.stale);
    model.set_ranking_state(list_state(cached.value.teams.len()));
    model.set_ranking(rows(cached.value.teams.iter().map(|team| RankingItem {
        position: team.position,
        change: team.change,
        team: team.team.as_str().into(),
        players: players(team),
        points: team.points,
    })));
}

fn rows<T: Clone + 'static>(rows: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows.into_iter().collect::<Vec<_>>()))
}

fn players(team: &data::Team) -> ModelRc<SharedString> {
    rows(team.players.iter().map(|player| player.as_str().into()))
}

fn list_state(len: usize) -> CommunityState {
    if len == 0 {
        CommunityState::Empty
    } else {
        CommunityState::Ready
    }
}

fn visible(window: &slint::Window) -> bool {
    let handle = window.window_handle();
    let Ok(RawWindowHandle::Win32(handle)) = handle.window_handle().map(|handle| handle.as_raw())
    else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: o handle pertence à janela viva.
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

fn open_url(url: &str) {
    let url = HSTRING::from(url);
    // SAFETY: a URL e o verbo são UTF-16 terminados em NUL e vivem durante a chamada.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        tracing::warn!("não foi possível abrir a notícia no navegador");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consulta_antiga_nao_sobrescreve_regiao_atual() {
        let revision = Revision::default();
        let old_global = revision.next();
        let europe = revision.next();
        let global = revision.next();
        let mut ranking = None;
        for (request, region) in [
            (global, RankingRegion::Global),
            (europe, RankingRegion::Europe),
            (old_global, RankingRegion::Global),
        ] {
            if revision.is_current(request) {
                ranking = Some((request, region));
            }
        }
        assert_eq!(ranking, Some((global, RankingRegion::Global)));
    }
}
