//! EXPERIMENT (uncommitted, gated behind TACET_CANON_PROBE): interrogate the recommender's
//! own knowledge of "great albums" by running a battery of free-text mood prompts through
//! `recommend_release_groups` and printing what the model returns — per prompt plus an
//! aggregated consensus ranking.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use tacet_rec::{LoadOptions, SeedSpec, SeedType};

use tacet::recommend::bundle::default_onnx_lifecycle;

fn default_bundle_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join("Library/Application Support/tacet/models/recommender/0.8.4-mini")
}

fn prompts() -> Vec<&'static str> {
    vec![
        // Generic canon framing.
        "greatest critically acclaimed albums of all time",
        "timeless landmark albums every music fan should hear",
        "masterpiece records considered essential listening",
        "iconic genre-defining albums",
        // Decades.
        "best albums of the 1970s",
        "best albums of the 1980s",
        "best albums of the 1990s",
        "best albums of the 2000s",
        "best albums of the 2010s",
        // Genres.
        "greatest jazz albums of all time",
        "greatest soul and r&b albums of all time",
        "greatest hip hop albums of all time",
        "greatest rock albums of all time",
        "greatest folk and singer-songwriter albums",
        "greatest electronic albums of all time",
        "greatest classical or modern composition albums",
        "greatest country and american roots albums",
        "greatest metal albums of all time",
        "greatest reggae dub albums",
    ]
}

/// mbid -> (artist, title, year, reciprocal-rank sum, best rank, hit count)
type Consensus = HashMap<String, (String, String, Option<i32>, f64, usize, usize)>;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let bundle = default_bundle_dir();
    let mut out_path: Option<PathBuf> = None;
    let mut argv = std::env::args().skip(1);
    while let Some(a) = argv.next() {
        if a == "--out" {
            match argv.next() {
                Some(v) => out_path = Some(PathBuf::from(v)),
                None => panic!("--out requires a file path"),
            }
        }
    }
    eprintln!("loading bundle {} ...", bundle.display());
    let opts = LoadOptions::embedded(default_onnx_lifecycle());
    let engine = tacet_rec::RecommenderEngine::load_with_options(&bundle, &opts)?;
    engine.wait_search_index();
    let st = engine.stats();
    eprintln!(
        "engine ready: {} release_groups={} artists={} vibe={} dim={}",
        st.model_version, st.release_groups, st.artists, st.vibe_loaded, st.dim
    );

    // mbid -> (artist, title, year, reciprocal-rank sum, best rank, hit count)
    let mut consensus: Consensus = Consensus::new();

    for prompt in prompts() {
        let ropts = tacet_rec::ReleaseGroupRecommendOptions {
            limit: 10,
            max_per_artist: 2,
            deduplicate_editions: true,
            ..Default::default()
        };
        let resp = engine.recommend_release_groups(
            &[SeedSpec {
                entity_type: SeedType::Mood,
                value: prompt.to_string(),
                weight: 1.0,
            }],
            &[],
            &ropts,
        )?;
        println!("\n═══ {prompt}");
        for (rank, rg) in resp.release_groups.iter().enumerate() {
            println!(
                "  {:>2}. {:<30} {:<28} [{}] ({:.3})",
                rank + 1,
                truncate(&rg.artist, 28),
                truncate(&rg.title, 26),
                rg.release_year
                    .map(|y| y.to_string())
                    .unwrap_or_else(|| "?".into()),
                rg.score,
            );
            let entry = consensus
                .entry(rg.release_group_mbid.clone())
                .or_insert_with(|| (String::new(), String::new(), None, 0.0, usize::MAX, 0));
            entry.0 = rg.artist.clone();
            entry.1 = rg.title.clone();
            entry.2 = rg.release_year;
            entry.3 += 1.0 / (rank as f64 + 1.0);
            entry.4 = entry.4.min(rank + 1);
            entry.5 += 1;
        }
    }

    let nprompts = prompts().len();
    let mut ranked: Vec<_> = consensus.into_iter().collect();
    ranked.sort_by(|a, b| b.1.3.total_cmp(&a.1.3));

    println!(
        "\n══════ CONSENSUS TOP 40 (sum of reciprocal ranks across {nprompts} prompts) ══════"
    );
    for (i, (mbid, (artist, title, year, rr, best, hits))) in ranked.iter().take(40).enumerate() {
        println!(
            "{:>2}. {:<30} {:<28} [{}]  rr={:.2} hits={} best=#{} {}",
            i + 1,
            truncate(artist, 30),
            truncate(title, 28),
            year.map(|y| y.to_string()).unwrap_or_else(|| "?".into()),
            rr,
            hits,
            best,
            &mbid[..8.min(mbid.len())],
        );
    }

    if let Some(path) = out_path {
        let mut w = std::io::BufWriter::new(std::fs::File::create(&path)?);
        for (mbid, (artist, title, year, rr, _, hits)) in &ranked {
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{:.4}\t{}",
                mbid,
                artist.replace('\t', " "),
                title.replace('\t', " "),
                year.map(|y| y.to_string()).unwrap_or_default(),
                rr,
                hits
            )?;
        }
        eprintln!("wrote {} rows to {}", ranked.len(), path.display());
    }
    Ok(())
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n - 1).collect();
        format!("{t}…")
    }
}
