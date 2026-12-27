//! Commands behind "Cine a dat primul", "Citate", "Cronologie" and „Dosar: [Nume]". Everything
//! comes from the local archive, except the texts of a story's other outlets, read once.

use newsro_core::citation::citation_title;
use newsro_core::dates::now_ms;
use newsro_core::dossier::Dossier;
use newsro_core::entities::NamedEntity;
use newsro_core::model::Article;
use newsro_core::quality::Comparison;
use newsro_core::quotes::{self, Quote};
use newsro_core::search::Sort;
use newsro_core::store::Filter;
use newsro_core::timeline::Timeline;
use serde::Serialize;
use tauri::State;

use crate::research::QueryArg;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

/// Ids of the articles with a clickbait headline, for the "Fără clickbait" quick filter.
#[tauri::command(async)]
pub fn clickbait_ids(articles: Vec<Article>) -> Vec<String> {
    articles.into_iter().filter(|a| newsro_core::quality::clickbait(&a.title).is_clickbait()).map(|a| a.id).collect()
}

#[derive(Serialize)]
pub struct ComparisonView {
    #[serde(flatten)]
    comparison: Comparison,
    markdown: String,
}

#[tauri::command]
pub async fn compare_story(state: State<'_, AppState>, articles: Vec<Article>, load: bool) -> CmdResult<ComparisonView> {
    let comparison = state.engine.compare_story(&articles, load).await;
    Ok(ComparisonView { markdown: comparison.markdown(), comparison })
}

#[derive(Serialize)]
pub struct QuoteView {
    #[serde(flatten)]
    quote: Quote,
    citation: String,
}

#[derive(Serialize)]
pub struct QuotesView {
    quotes: Vec<QuoteView>,
    markdown: String,
}

/// The quotes of the open article.
#[tauri::command(async)]
pub fn article_quotes(state: State<'_, AppState>, article: Article) -> QuotesView {
    let content = state.engine.cached_article(&article.url);
    let found = quotes::extract(content.as_ref().map_or(&[], |c| c.blocks.as_slice()));
    let author = article.author.as_deref().or(content.as_ref().and_then(|c| c.author.as_deref()));
    let title = content.as_ref().map_or_else(|| citation_title(&article), |c| c.title.clone());
    let markdown = quotes::markdown(&found, &article, author, Some(&title));
    let quotes = found.into_iter().map(|quote| QuoteView { citation: quotes::citation(&quote.text, &article, author), quote }).collect();
    QuotesView { quotes, markdown }
}

/// "Evoluția subiectului" of an article, or the "Cronologie" of a typed search.
#[tauri::command(async)]
pub fn get_timeline(state: State<'_, AppState>, article: Option<Article>, query: Option<QueryArg>) -> CmdResult<Timeline> {
    let store = state.engine.store();
    match article {
        Some(a) => store.topic_timeline(&a),
        None => {
            let query = query.unwrap_or_default().read();
            let filter = Filter {
                mode: query.mode,
                sources: &query.sources,
                period: query.period,
                video_only: query.video_only,
                subsites: query.subsites.clone(),
                is_browsing: query.is_browsing,
                oldest_first: query.sort == Sort::Oldest,
            };
            store.search_timeline(&query.text, &filter)
        }
    }
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct DossierView {
    #[serde(flatten)]
    dossier: Dossier,
    markdown: String,
}

#[tauri::command(async)]
pub fn get_dossier(state: State<'_, AppState>, norm: String) -> CmdResult<Option<DossierView>> {
    let found = state.engine.store().dossier(&norm).map_err(|e| e.to_string())?;
    Ok(found.map(|dossier| DossierView { markdown: dossier.markdown(now_ms()), dossier }))
}

/// The dossier of a search or a topic, when at least two articles name it.
#[tauri::command(async)]
pub fn find_dossier(state: State<'_, AppState>, text: String) -> Option<NamedEntity> {
    state.engine.store().matching_entity(&text).ok().flatten()
}

/// "Persoane & Instituții" under an article.
#[tauri::command(async)]
pub fn article_dossiers(state: State<'_, AppState>, article: Article) -> Vec<NamedEntity> {
    let store = state.engine.store();
    let body = store.body(&article.id).ok().flatten();
    store.article_dossiers(&article.title, &article.summary, body.as_deref()).unwrap_or_default()
}
