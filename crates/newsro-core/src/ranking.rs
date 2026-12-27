//! Cross-source importance ranking: dedupe → cluster → score
//! (convergence across outlets + homepage prominence + recency − noise).

use std::collections::{HashMap, HashSet};

use crate::cluster;
use crate::model::{Article, RankedStory, ScoreBreakdown, Source};
use crate::text::slug;

#[derive(Debug, Clone)]
pub struct RankingConfig {
    pub cluster_window_ms: i64,
    pub cluster_threshold: f64,
    pub duplicate_threshold: f64,
    pub convergence_two_sources: f64,
    pub convergence_per_extra_source: f64,
    pub convergence_per_extra_article: f64,
    pub convergence_extra_article_cap: f64,
    pub prominence_max: f64,
    pub prominence_decay: f64,
    pub prominence_second_source_factor: f64,
    pub recency_max: f64,
    pub recency_half_life_ms: f64,
    pub noise_penalty: f64,
}

impl Default for RankingConfig {
    fn default() -> Self {
        RankingConfig {
            cluster_window_ms: 36 * 3600 * 1000,
            cluster_threshold: 0.30,
            duplicate_threshold: 0.80,
            convergence_two_sources: 4.0,
            convergence_per_extra_source: 2.0,
            convergence_per_extra_article: 0.3,
            convergence_extra_article_cap: 1.0,
            prominence_max: 3.0,
            prominence_decay: 6.0,
            prominence_second_source_factor: 0.5,
            recency_max: 4.0,
            recency_half_life_ms: 6.0 * 3600.0 * 1000.0,
            noise_penalty: 8.0,
        }
    }
}

/// Removes same-URL items and near-identical headlines from the same outlet (keeps the newest).
pub fn deduplicate(input: &[Article], config: &RankingConfig) -> Vec<Article> {
    let mut by_id: HashMap<&str, &Article> = HashMap::new();
    for a in input {
        match by_id.get(a.id.as_str()) {
            Some(e) if e.published_at >= a.published_at => {}
            _ => {
                by_id.insert(&a.id, a);
            }
        }
    }
    let mut unique: Vec<&Article> = by_id.into_values().collect();
    unique.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| a.id.cmp(&b.id)));
    cluster::distinct(&unique, config).into_iter().map(|i| unique[i].clone()).collect()
}

/// Groups articles about the same story across outlets (see [`crate::cluster`]). Used by Astăzi,
/// Ediție pe dată, "Breaking acum", "Cine a dat primul" and the speed score, so they always agree
/// on what one story is.
pub fn cluster(input: &[Article], config: &RankingConfig) -> Vec<Vec<Article>> {
    let articles = deduplicate(input, config);
    let refs: Vec<&Article> = articles.iter().collect();
    cluster::groups(&refs, config).into_iter().map(|g| g.into_iter().map(|i| articles[i].clone()).collect()).collect()
}

fn distinct_sources(cl: &[Article]) -> usize {
    cl.iter().map(|a| a.source).collect::<HashSet<Source>>().len()
}

fn convergence(cl: &[Article], c: &RankingConfig) -> f64 {
    let sources = distinct_sources(cl);
    if sources < 2 {
        return 0.0;
    }
    let base = c.convergence_two_sources + (sources - 2) as f64 * c.convergence_per_extra_source;
    base + ((cl.len() - sources) as f64 * c.convergence_per_extra_article).min(c.convergence_extra_article_cap)
}

fn prominence(ranks: &[(&Article, usize)], c: &RankingConfig) -> f64 {
    let mut best: HashMap<Source, usize> = HashMap::new();
    for (a, r) in ranks {
        let e = best.entry(a.source).or_insert(*r);
        *e = (*e).min(*r);
    }
    let mut scores: Vec<f64> = best.values().map(|&r| c.prominence_max * (-(r as f64) / c.prominence_decay).exp()).collect();
    scores.sort_by(|a, b| b.total_cmp(a));
    match scores.as_slice() {
        [] => 0.0,
        [a] => *a,
        [a, b, ..] => a + b * c.prominence_second_source_factor,
    }
}

fn choose_lead<'a>(cl: &'a [Article], ranks: &[(&'a Article, usize)]) -> &'a Article {
    if let Some((top, _)) = ranks.iter().min_by_key(|(_, r)| *r) {
        if top.image_url.is_some() {
            return top;
        }
    }
    cl.iter()
        .reduce(|best, a| {
            let (bi, ai) = (best.image_url.is_some(), a.image_url.is_some());
            if ai != bi {
                return if ai { a } else { best };
            }
            if a.published_at > best.published_at {
                a
            } else {
                best
            }
        })
        .expect("non-empty cluster")
}

/// Ranks articles into stories. `homepage_slugs` lists each outlet's homepage order (0 = lead).
pub fn rank(articles: &[Article], homepage_slugs: &HashMap<Source, Vec<String>>, now: i64, config: &RankingConfig) -> Vec<RankedStory> {
    let positions: HashMap<Source, HashMap<&str, usize>> = homepage_slugs
        .iter()
        .map(|(s, slugs)| {
            let mut m = HashMap::new();
            for (i, sl) in slugs.iter().enumerate() {
                m.entry(sl.as_str()).or_insert(i);
            }
            (*s, m)
        })
        .collect();
    let mut stories: Vec<RankedStory> = cluster(articles, config)
        .into_iter()
        .map(|cl| {
            let slugs: Vec<String> = cl.iter().map(|a| slug(&a.url)).collect();
            let ranks: Vec<(&Article, usize)> = cl
                .iter()
                .zip(&slugs)
                .filter_map(|(a, s)| positions.get(&a.source).and_then(|m| m.get(s.as_str())).map(|&r| (a, r)))
                .collect();
            let lead = choose_lead(&cl, &ranks).clone();
            let mut related: Vec<Article> = cl.iter().filter(|a| a.id != lead.id).cloned().collect();
            related.sort_by_key(|a| std::cmp::Reverse(a.published_at));
            let newest = cl.iter().map(|a| a.published_at).max().unwrap_or(now);
            let age = (now - newest).max(0) as f64;
            let breakdown = ScoreBreakdown {
                convergence: convergence(&cl, config),
                prominence: prominence(&ranks, config),
                recency: config.recency_max * 0.5f64.powf(age / config.recency_half_life_ms),
                noise_penalty: if lead.is_noise { config.noise_penalty } else { 0.0 },
            };
            let score = breakdown.convergence + breakdown.prominence + breakdown.recency - breakdown.noise_penalty;
            RankedStory {
                source_count: distinct_sources(&cl),
                homepage_rank: ranks.iter().map(|r| r.1).min(),
                lead,
                related,
                score: (score * 100.0).round() / 100.0,
                breakdown,
            }
        })
        .collect();
    stories.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| b.lead.published_at.cmp(&a.lead.published_at)));
    stories
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Category;

    pub(crate) fn article(title: &str, source: Source, hours_ago: f64) -> Article {
        let path = crate::text::fold(title).replace(' ', "-");
        let url = format!("{}/stiri/{path}", source.home());
        Article {
            id: crate::text::canonical(&url),
            source,
            title: title.into(),
            summary: String::new(),
            url,
            image_url: Some("https://example.com/i.jpg".into()),
            published_at: 1_797_114_000_000 - (hours_ago * 3600.0 * 1000.0) as i64,
            category: Category::Actualitate,
            is_noise: false,
            author: None,
            video: false,
            precision: None,
            previous_title: None, previous_summary: None, content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    #[test]
    fn clusters_the_same_story_across_outlets_and_ranks_it_first() {
        let now = 1_797_114_000_000;
        let articles = vec![
            article("Explozie devastatoare la o rafinărie din Serbia", Source::Digi24, 1.0),
            article("Explozii devastatoare la rafinăria din Serbia: zeci de răniți", Source::Protv, 1.5),
            article("Serbia: explozie devastatoare la rafinărie", Source::Hotnews, 2.0),
            article("Bugetul pentru 2027 a fost aprobat de Guvern", Source::Agerpres, 0.5),
            article("Meci spectaculos în Liga 1 aseară", Source::Kanald, 0.2),
        ];
        let ranked = rank(&articles, &HashMap::new(), now, &RankingConfig::default());
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].source_count, 3);
        assert!(crate::text::fold(&ranked[0].lead.title).contains("serbia"));
        assert!(ranked[0].score > ranked[1].score);
    }

    #[test]
    fn removes_same_outlet_near_duplicates_and_same_urls() {
        let mut a = article("Guvernul a aprobat bugetul pentru anul viitor", Source::Digi24, 1.0);
        let b = article("Guvernul a aprobat bugetul pentru anul viitor", Source::Digi24, 2.0);
        a.url.push_str("-2");
        a.id.push_str("-2");
        let c = b.clone();
        let out = deduplicate(&[a, b, c], &RankingConfig::default());
        assert_eq!(out.len(), 1);
        assert!(out[0].url.ends_with("-2"), "keeps the newest");
    }

    #[test]
    fn noise_never_clusters_and_is_penalized() {
        let mut ad = article("Explozie de reduceri la rafinăria din Serbia", Source::Digi24, 0.1);
        ad.is_noise = true;
        let real = article("Explozie devastatoare la rafinăria din Serbia", Source::Protv, 0.2);
        let ranked = rank(&[ad, real], &HashMap::new(), 1_797_114_000_000, &RankingConfig::default());
        assert_eq!(ranked.len(), 2);
        assert!(!ranked[0].lead.is_noise);
        assert!(ranked[1].breakdown.noise_penalty > 0.0);
    }

    #[test]
    fn homepage_prominence_boosts_a_story() {
        let a = article("Primul subiect important al zilei", Source::Digi24, 3.0);
        let b = article("Alt subiect complet diferit astăzi", Source::Protv, 3.0);
        let slugs = HashMap::from([(Source::Protv, vec![slug(&b.url)])]);
        let ranked = rank(&[a, b.clone()], &slugs, 1_797_114_000_000, &RankingConfig::default());
        assert_eq!(ranked[0].lead.id, b.id);
        assert_eq!(ranked[0].homepage_rank, Some(0));
    }
}
