# Evolving a Music Listening-Habits Simulation Algorithm

> This is the research behind the current hierarchical listening model. It is about believable listening patterns, not about evading detection.

*Research date: 2026-12-11. Exact source URLs are in Sources at the end. Scope explicitly excludes detection-evasion / anti-fraud bypass. The goal framed here is product quality: a believable, explainable, personal listening simulator / forecaster / queue planner.*

## Summary

**Build a hierarchical, semi-Markov generative model, not a bigger bag-shuffle and not (yet) a per-user neural sequence model.**

Recommended architecture in one line:

> **Archetype prior -> personalized posterior (empirical-Bayes shrinkage) -> day regime -> context/session intent (semi-Markov) -> session initiation & length -> track choice by soft log-linear scoring (affinity + familiarity/satiation + context fit + transition coherence + novelty − repetition cost) -> skip/completion hazard -> taste drift over weeks.**

The current design (7 archetypes, weighted shuffle-without-replacement bags, recency penalty, per-track/artist caps, liked/most-played mix, session-length distributions, skip timing, pacing to a yearly target) already has the right *ingredients*. Its ceiling is structural:

1. **Bags without replacement + hard caps make listening too uniform.** Real artist play counts are heavy-tailed: in Last.fm histories, songs-per-artist follows a truncated power law whose exponent varies by user, consistent with preferential attachment (probability ∝ past frequency) - https://www.researchgate.net/publication/289488614_Let_the_music_be_your_master_Power_laws_and_music_listening_habits (index, 2026-12-11). Hard share caps truncate exactly that tail; bags suppress the binge/cluster repeats real listeners produce.
2. **A monotonic recency penalty cannot express familiarity -> satiation -> rediscovery.** Repeated listening generally increases liking/familiarity effects, while very recent repetition satiates; the curve is non-monotonic and track-specific.
3. **Independent sessions miss intent persistence.** Next-song research shows sequence context is a strong signal: a global first-order Markov model reached P@5 43.9% vs 3.2% for a popularity baseline in the summarized playlog study, and predictability rose with session length, consistent with stable within-session mood - https://lacuna.tiptreesystems.com/work/mining-music-playlogs-for-next-song-recommendations (index, 2026-12-11).
4. **Pacing to a yearly target as feedback makes days too regular** (negative autocorrelation, too little variance). Pace the *distribution* (regime probabilities, session intensity), and let totals emerge; use target only as a slow prior on intensity, with uncertainty shown to the user.
5. **Discrete archetypes should become priors, not identities.** Blend archetypes (mixture weights), then shrink toward the user's own history as data arrives. That single change enables persona explanation ("62% Deep-Dive Explorer, 38% Comfort Repeater, because…"), forecasting, and graceful cold-start.

**Build first (ranked):** (1) evaluation harness + event schema, (2) history import + personalized parameter fitting, (3) context/circadian/weekly session generator, (4) soft scoring replacing bags/caps, (5) session-coherence transitions, (6) skip hazard model, (7) preview/explanation/forecast UI, (8) taste drift, (9) pooled embeddings/neural only with consented corpus.

Critical platform constraint: since 2024-11-27, **new** Spotify Web API apps cannot access Related Artists, Recommendations, Audio Features, or Audio Analysis (existing extended-mode apps unaffected) - https://developer.spotify.com/blog/2024-11-27-changes-to-the-web-api (index, 2026-12-11). Do not design mood/energy features that assume Spotify audio features for new users. Use genre/artist/playlist co-occurrence, era, explicit user context labels, and optionally third-party/open metadata.

---

## Findings

### 1. State of the art: session modeling & sequential recommendation

**Taxonomy.** Sequential recommenders evolved Markov-chain -> RNN (GRU4Rec, session-based) -> CNN (local n-gram patterns) -> self-attention (SASRec causal; BERT4Rec bidirectional masked) - https://deepwiki.com/imsheridan/DeepRec/7-sequential-recommendation (index, 2026-12-11). In music specifically, deep models are used (a) to extract latent item factors from audio/metadata and (b) to learn sequential patterns from playlists/sessions for playlist continuation - Schedl 2019 review, https://www.frontiersin.org/journals/applied-mathematics-and-statistics/articles/10.3389/fams.2019.00044/pdf (index, 2026-12-11).

**What transfers to a desktop simulator, and what doesn't:**

| Approach | Data need | Fit here |
|---|---|---|
| First-order Markov over tracks | Large pooled playlogs; per-user graph is extremely sparse | Only with **backoff**: track->artist->genre/cluster transitions from the user's own history + playlists |
| Item2Vec / Word2Vec embeddings | Playlists/sessions as "sentences"; co-occurrence | **Good.** Trainable on user's playlists + library; recency-weighted session centroid; short prefixes (last ~5 tracks) worked best in playlist-continuation tests - https://revistaes.com.br/artigos/embeddings-de-faixas-com-word2vec-para-continuacao-automatica-de-playlists?lang=en (index, 2026-12-11) |
| GRU4Rec / SASRec / BERT4Rec | Millions of sequences to beat simple baselines; item vocabulary coverage | **Poor per-user** (one user's history = sparse, cold tracks unseen). Viable later as a *pooled, consented, anonymized* model or pretrained embeddings shipped with the app, fine-tuned/shrunk per user |
| Session-centroid drift (random-walk intent) | Embeddings or genre vectors only | **Best value.** Session intent vector starts at context centroid, drifts slightly per track; score = cosine(track, intent). Produces coherent arcs, gradual mood shifts, occasional jumps |
| Hierarchical / semi-Markov context model | Session labels inferred from time/source/cluster | **Core recommendation.** Models *why* a session exists, which track-level models ignore |

Key insight: recommenders optimize *next-item accuracy*; a simulator must optimize *distributional realism over days* (variance, clustering, repeats, gaps, skips). A model can be accurate next-track and still generate unrealistic weeks (e.g., always picking the mode). Sample from calibrated distributions; don't argmax. Temperature/entropy of the choice distribution is itself a persona parameter (explorers = high entropy).

**Proposed track-choice scoring** (replace bag + caps):

```
score(track) = w_aff · affinity(track, artist) # long-term taste, power-law-ish
 + w_fam · familiarity(track) # log(1+plays), capped
 − w_sat · satiation(track, artist, genre) # decays with hours/days since plays, accumulates in-session
 + w_ctx · context_fit(track, session_intent)
 + w_tr · transition(prev_track -> track) # backoff Markov / embedding cosine
 + w_nov · novelty(track) # never/rarely played, discovery budget
 − w_rep · recent_repeat_cost
P(track) = softmax(score / temperature_persona)
```

Constraints (artist share, track repeats) become **soft penalties with persona-specific strength**, plus rare hard guardrails only for product sanity (e.g., no identical track back-to-back unless "repeat-one binge" event fires - real listeners do loop songs; model it as an explicit low-probability event, not an impossibility).

Familiarity/satiation as two timescales: fast satiation (hours-days, suppresses immediate repeats but allows same-artist clustering), slow familiarity (weeks, raises affinity), and a **rediscovery term** that rises after long absence for formerly-loved tracks (nostalgia bump). This replaces the single recency penalty.

### 2. Mood/context clustering, circadian & weekly rhythms

Evidence is strong but effect sizes at population level are subtle - design accordingly (nudge distributions, don't hard-switch genres by hour).

- Over **2 billion** Spotify streaming events divide into **five time blocks** - morning (~06:00), afternoon (~12:00), evening (~20:00), night (~23:00), late night/early morning (~04:00) - in consistent order; on weekends the evening block lengthens and night onset shifts later (Fri ~03:00, Sat ~04:00 vs weekday ~23:00). Mean audio-feature differences are small (mean tempo 122.3-122.8 BPM across blocks); what changes is the *distribution/range* drawn from - https://royalsocietypublishing.org/rsos/article/8/11/210885/95935/Diurnal-fluctuations-in-musical-preferenceDiurnal (index, 2026-12-11).
- Context dimensions that matter in user studies: **mood, activity, location, time of day, weather, social setting**. Giving users control over context (ContextPlay, N=114) raised perceived quality without increasing cognitive load; mood/weather/location most influenced perception - https://repository.tudelft.nl/file/File_03f591ca-6b0b-4fd9-aeac-8738b9917fe3?preview=1 (index, 2026-12-11). Product implication: expose context as editable chips/sliders in queue preview, not hidden inference only.

**Design:**
- **Session contexts as latent states**, e.g. Focus/Work, Commute, Workout, Social/Party, Relax/Evening, Sleep/Wind-down, Discovery, Comfort/Binge. Infer per-user by clustering their sessions on: start hour, weekday/weekend, duration, source playlist type, genre mix, skip rate, repeat rate, explicit labels if given. Name clusters from dominant features; let user rename/merge - explanation and control in one move.
- **Semi-Markov transitions**: context persists with duration-dependent exit hazard (a workout session doesn't become sleep mid-track); transition matrix conditioned on time-of-day block + weekday/weekend. Day **regimes** above contexts: Normal, Busy/Low-listening, Travel, Weekend-social, Sick/rest, Discovery-burst - regime Markov chain with weekly seasonality generates realistic day-to-day variance and autocorrelation.
- **Circadian intensity**: session-start rate as Fourier series (24h + 12h harmonics) × weekday multiplier, phase-shifted per persona (night owl vs early bird) and fitted per user when history exists. Session length: lognormal or negative-binomial in tracks, parameters per context (commute = truncated by arrival; focus = long, low-skip; social = medium, high-variance).
- Without Spotify audio features (see Summary), context fit uses: genre vectors, artist clusters, release era, playlist membership/tags, explicitness, duration, and user-assigned track tags. If the app already has grandfathered audio-feature access, treat energy/valence/tempo as *optional enrichment* behind a feature flag, never a dependency.

### 3. Skip prediction research

The Spotify Sequential Skip Prediction Challenge (WSDM 2019) is the reference setup: ~130M training sessions of 10-20 tracks; given the first half (with interactions), predict skips in the second half. Skip granularity: `skip_1` very brief, `skip_2` brief (the prediction target), `skip_3` most played, `not_skipped` - https://people.eng.unimelb.edu.au/jianzhongq/wsdm19-cup-reports/reports/report13.pdf and https://arxiv.org/pdf/1903.11833 (index, 2026-12-11). Winning approaches: RNN seq2seq with session-context encoding, and gradient-boosted trees over acoustic + session features (MAA ~0.55-0.60; i.e., skip prediction is genuinely hard/noisy - calibrate probabilities, don't pretend determinism). Reported base rates in that literature: ~24% of tracks skipped within 5s, ~35% before 30s. The underlying Music Streaming Sessions Dataset (160M sessions, 3.7M tracks, audio features, seek/pause/context flags, plus a uniformly-random subset enabling counterfactual evaluation) is the canonical public corpus - https://www.alphaxiv.org/abs/1901.09851 (index, 2026-12-11).

**Design for the simulator - a hazard model, not a coin flip:**
- `P(skip)` via logistic model on: familiarity (known-loved ↓, unknown ↑), context mismatch (distance from session intent centroid ↑), position in session, previous-track skipped (skip clustering ↑), recent repeats/satiation ↑, source (user-picked ↓↓, algorithmic/discovery ↑), track length, artist affinity. Coefficients per archetype, fitted per user from history (`skipped`, `ms_played`, `reason_end`).
- **Skip timing** as a mixture: early rejection (lognormal, median ~5-15s), mid-track boredom (uniform-ish hazard), near-end skip (last 15%). Completion probability and `ms_played` distribution should match the user's empirical completion curve by familiarity bucket.
- Skips feed back: a skip slightly shifts session intent away from that track's cluster and raises next-track skip probability (state, not independence). Two-three consecutive skips raise session-abandonment hazard.

### 4. Personalization from user history

Tier the data sources by richness; design the model so each tier *shrinks* the archetype prior toward the user (empirical Bayes), with confidence displayed.

| Tier | Source | What you get | Limits |
|---|---|---|---|
| 0 | Seed + archetype choice + sliders | Prior only | Generic; label as such |
| 1 | Spotify Web API: top artists/tracks, liked/saved, playlists, recently played | Top items over `short_term` (~4 weeks), `medium_term` (~6 months), `long_term` (~1 year), max 50 per call - https://developer.spotify.com/documentation/web-api/reference/get-users-top-artists-and-tracks (index, 2026-12-11); recently played capped at 50 | Affinity ranks, not counts/timestamps/skips; no audio features/recommendations/related-artists for new apps |
| 2 | **Extended Streaming History import** (user-requested data export) | Lifetime per-play: end timestamp (UTC), `ms_played`, track/artist/album/URI, `reason_start`/`reason_end`, `shuffle`, `skipped`, `offline`, platform - http://support.spotify.com/gy/article/understanding-your-data/ (index, 2026-12-11) | User friction; delivery can take days-weeks; handle missing/`null` skip flags in older entries, deduplicate, convert UTC->local timezone carefully |
| 3 | ListenBrainz / Last.fm import; in-app feedback (like/skip/rename context, preview edits) | Cross-service history; live preference signals | Coverage varies; API terms change - keep importers modular |

**Fitting from Tier 2 (the gold tier)** - estimate directly: circadian phase/amplitude + weekday multipliers; sessions/day and length distributions (define session = gap threshold, e.g. >30-60 min inactivity; MSSD used ≤60s between tracks for *active* sessions - pick and document your definition, it changes all stats); artist concentration (power-law exponent / Gini / top-10 share); repeat-interval distribution; skip rate & timing by familiarity; context clusters; discovery rate (first-ever plays/week) and retention (replayed within 30 days). Then simulate *forward from the fitted posterior*, not from archetype defaults.

Privacy/architecture: parse history **locally on desktop**, store derived parameters + aggregates, offer raw-data deletion. This is both a trust feature and simplifies compliance. Never require history import for core value - Tier 1 should already feel personal.

### 5. Evaluation methods for generated listening days

This is the highest-leverage missing piece: without it, every "improvement" is vibes. Synthetic-data evaluation separates **fidelity** (resembles real), **utility** (works for downstream task), and privacy; fidelity tools include KS distance, Wasserstein/MMD, and temporal-structure checks - https://www.aheadinnovationlabs.com/blog/what-is-a-good-measure-of-synthetic-data-accuracy (index, 2026-12-11). Beyond-accuracy recommender metrics (diversity, novelty, serendipity, coverage) complement accuracy - https://livebook.manning.com/learn/concepts/novelty--domain-concept/ai-model-evaluation (index, 2026-12-11).

**Concrete harness:**
1. **Backtest protocol:** for each consenting test user with history, fit on months 1..N−1, simulate month N many times (≥100 seeds), compare distributions - never single-run comparisons.
2. **Marginal fidelity (KS / Wasserstein / JSD):** sessions/day, session start hour (circular), session duration & tracks, minutes/day & /week, skip rate, `ms_played` completion curve, repeat interval, days-since-last-play at play time, new-track share.
3. **Concentration & diversity:** artist/track share Gini & HHI, top-1/5/10 artist share, entropy of genre mix, catalog coverage, intra-session diversity (mean pairwise distance), novelty rate.
4. **Temporal structure:** lag-1 and lag-7 autocorrelation of daily minutes, weekday/weekend ratio, burstiness (variance/mean of plays per artist-week), context transition matrix distance, session-length vs start-hour joint distribution.
5. **Sequential fidelity:** transition coherence (embedding cosine of adjacent tracks), same-artist adjacency rate, skip-after-skip rate - compare simulated vs real.
6. **Calibration:** forecast intervals for next-7/28-day minutes and top-artist probability: PIT histograms, interval coverage, CRPS/log-score. A forecast product lives or dies here.
7. **Two-sample discriminator:** train a classifier real-vs-simulated days; AUC -> 0.5 is the goal, and its top features tell you *what* still looks fake. (Use for product realism diagnostics.)
8. **Human plausibility:** blind A/B - users rate own simulated week vs shuffled-baseline week ("does this feel like you?"), plus queue-preview acceptance/edit rate in product telemetry (consented).
9. **Invariants/guardrails in CI:** no impossible timestamps, totals within stated uncertainty, seed reproducibility, parameter-recovery tests (simulate from known params -> refit -> recover).

Report a small **realism scorecard** per release, not one magic number.

### 6. Product features this enables

- **Forecasting:** "Next 28 days: 1,900-2,600 minutes (80% interval); most likely top artist X (34%); discovery burst likely if you keep Friday sessions." Monte-Carlo over regimes; show fan chart, not point estimate.
- **Persona explanation:** archetype mixture + evidence: "Comfort Repeater 58% - top-10 artists = 71% of plays, repeat interval median 3 days; Night Owl - 41% of minutes after 22:00." Confidence grows with imported data tier. Editable: sliders for exploration, familiarity, session length, context mix - re-simulate live.
- **Queue / day preview:** generate tomorrow's likely sessions with per-track "why" (context fit, familiarity, rediscovery, discovery slot), allow swap/remove/pin, regenerate one session without redoing the day. Context chips editable (ContextPlay evidence: control ↑ perceived quality).
- **Taste drift:** longitudinal research (15 years, >40k Last.fm users, 542M plays) shows taste broadens then narrows/personalizes with nostalgia for youth-era music - https://www.gu.se/en/news/we-get-less-favourite-songs-as-we-age (index, 2026-12-11). Implement drift as: exponentially-weighted affinity (multiple half-lives), discovery bursts (regime), changepoint detection on genre/artist shares, "rediscovery queue" of lapsed favorites, era/nostalgia term. Visualize drift timeline; let users scrub "simulate me as of 2022 vs now."
- **Goal pacing with uncertainty:** replace deterministic pacing with "probability of hitting yearly target under current habits" + which lever (one extra focus session/week) moves it most.
- **What-if / counterfactual days:** "What if weekdays were focus-only?" - regime/context overrides in the simulator.

### 7. Ranked evolution roadmap

Effort = rough solo/small-team estimate. Impact = realism + product unlock.

| Rank | Build | Effort | Data needs | Why / unlock |
|---|---|---|---|---|
| 1 | **Evaluation harness + event schema** (backtest, scorecard, discriminator, CI invariants) | 1-2 wks | A few consented histories or public MSSD/LFM samples for sanity ranges | Makes every later change measurable; prevents regression to "too regular" |
| 2 | **History import (Extended Streaming History) + Tier-1 API personalization + empirical-Bayes fitting** | 2-4 wks | User export file; Spotify OAuth for top/liked/recent | Biggest realism jump per user; enables explanation & forecast credibility |
| 3 | **Context/regime semi-Markov session generator** (circadian Fourier intensity, weekday multipliers, day regimes, per-context length/skip params) | 2-3 wks | Fitted from #2; archetype priors otherwise | Fixes day-shape realism: variance, clustering, weekend shift |
| 4 | **Soft log-linear track scoring** replacing bags/caps (affinity power-law, familiarity/satiation/rediscovery, novelty budget, temperature) | 1-2 wks | Library + play counts | Fixes concentration tail, binge/loop events, repeat intervals |
| 5 | **Session coherence**: genre/artist-cluster backoff transitions + Item2Vec embeddings from user playlists, intent-centroid drift, MMR-style diversity control | 2-3 wks | Playlists/library co-occurrence | Sessions feel like *a mood*, not shuffled library |
| 6 | **Skip hazard + timing mixture + abandonment**, stateful feedback | 1 wk | `skipped`/`ms_played`/`reason_end` from #2; priors otherwise | Realistic completion/skip texture; better minutes forecast |
| 7 | **Product surface**: persona card with evidence, day/queue preview with why + edit/regenerate, forecast fan chart, what-if sliders | 2-4 wks (parallelizable after #3) | Outputs of #2-#6 | Turns algorithm into a product users can see/control |
| 8 | **Taste drift**: multi-half-life affinity, discovery bursts, changepoints, rediscovery/nostalgia, drift timeline | 2 wks | ≥6-12 months history for full value | Long-horizon realism; retention feature |
| 9 | **Pooled neural sequence model / shipped pretrained embeddings** (SASRec-style), only with consented anonymized corpus or licensed data; per-user shrinkage adapter | 4-8+ wks + data/legal | Large multi-user sequences | Marginal over #5 for most users; cold-track coverage. **Do not start here** |

**Explicitly avoid:** LLM generating track-by-track queues (uncontrolled distributions, cost, no calibration); per-user transformer training (data-starved); hard mood-by-hour genre switching (effect sizes are small); depending on Spotify audio-features/recommendations endpoints for new apps; deterministic target pacing.

**Suggested sequencing:** #1 -> #2+#3+#4 as one "realism core" milestone -> ship preview/explanation (#7, thin version) -> #5+#6 -> #8 -> revisit #9 only if scorecard shows transition coherence is the top discriminator feature.

## Could not verify

- Current Spotify API quota/extended-mode terms beyond the 2024-11-27 change and top-items reference (index sources conflict on 2025-2026 development-mode details); verify in the developer dashboard before committing to Tier-1 scope.
- Exact skip base rates for *this app's* user population - literature rates (~24% <5s, ~35% <30s) are platform-wide and context-dependent; fit from imported histories.
- Whether the app holds grandfathered extended-mode API access (changes audio-feature feasibility) - mission did not specify.
- Effort estimates assume existing seed/archetype/session code is reusable; no codebase was inspected.

## Sources

Read 2026-12-11.

- Spotify Web API changes, 2024-11-27 - https://developer.spotify.com/blog/2024-11-27-changes-to-the-web-api
- Spotify Get User's Top Items - https://developer.spotify.com/documentation/web-api/reference/get-users-top-artists-and-tracks
- Spotify data export / Extended Streaming History fields - http://support.spotify.com/gy/article/understanding-your-data/
- Heggli et al., Diurnal fluctuations in musical preference, *R. Soc. Open Sci.* 2021 - https://royalsocietypublishing.org/rsos/article/8/11/210885/95935/Diurnal-fluctuations-in-musical-preferenceDiurnal
- Music Streaming Sessions Dataset - https://www.alphaxiv.org/abs/1901.09851
- Spotify Sequential Skip Prediction Challenge reports - https://people.eng.unimelb.edu.au/jianzhongq/wsdm19-cup-reports/reports/report13.pdf ; https://arxiv.org/pdf/1903.11833
- Mining Music Playlogs for Next Song Recommendations (summary) - https://lacuna.tiptreesystems.com/work/mining-music-playlogs-for-next-song-recommendations
- Schedl, Deep Learning in Music Recommendation Systems, 2019 - https://www.frontiersin.org/journals/applied-mathematics-and-statistics/articles/10.3389/fams.2019.00044/pdf
- Sequential recommendation taxonomy (Markov/RNN/CNN/SASRec/BERT4Rec) - https://deepwiki.com/imsheridan/DeepRec/7-sequential-recommendation
- Word2Vec track embeddings for playlist continuation - https://revistaes.com.br/artigos/embeddings-de-faixas-com-word2vec-para-continuacao-automatica-de-playlists?lang=en
- ContextPlay (context control user study) - https://repository.tudelft.nl/file/File_03f591ca-6b0b-4fd9-aeac-8738b9917fe3?preview=1
- Power laws and music listening habits - https://www.researchgate.net/publication/289488614_Let_the_music_be_your_master_Power_laws_and_music_listening_habits
- Longitudinal taste/age study summary (Univ. of Gothenburg) - https://www.gu.se/en/news/we-get-less-favourite-songs-as-we-age
- Synthetic-data evaluation (fidelity/utility, KS/Wasserstein) - https://www.aheadinnovationlabs.com/blog/what-is-a-good-measure-of-synthetic-data-accuracy
- Beyond-accuracy metrics (diversity/novelty/serendipity) - https://livebook.manning.com/learn/concepts/novelty--domain-concept/ai-model-evaluation
