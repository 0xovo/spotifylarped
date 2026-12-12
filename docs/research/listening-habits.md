# Listening Habits Profile Generator - Research Report

> This is the research the listening model was first tuned from. Numbers marked estimate are estimates, not measurements.
## The science of real music-streaming listening habits, with a concrete sampling parameter table

Date of research: 2026-12-07. Confidence key: **[S] sourced** = directly in a cited source; **[D] derived** = arithmetic from sourced numbers; **[E] educated estimate** = no direct published distribution found - range is a synthesis/estimate and is flagged as such in section 7 and the table.

---

## Summary

- **Sessions are short-to-medium, right-skewed and heavy-tailed - never model them as Normal or Poisson in minutes.** The best-fitting published families are **Weibull and log-normal** (Pandora: 4.03M sessions; Last.fm/PMusic hierarchical work). A defensible central session is **~30-60 min** (Last.fm-1K-derived mean 44.4 / median 41.3 min is the only published mean/median pair found, and its provenance is weak - see section 1), with a long tail to 2-4 h lean-back sessions and a large mass of <10 min micro-sessions that the flagship Spotify dataset *excludes by design*.
- **Skips are the norm, not the exception, and they are front-loaded.** Lamere (billions of Spotify plays): **24.14% skipped in <5 s, 35.05% in <30 s, 48.6% before the track ends; 14.65 skips/hour**. In the MSSD's stricter graded definitions the **non-skip (full-play) rate is only 34-35% at every session position**. Per-track skip probability should be sampled per-user (Beta distribution), not fixed globally.
- **The day has a reliable wave, the week has a phase shift.** Listening is near-zero ~03:00-05:00, rises 06:00-08:00, sustains through the workday, peaks **15:00-16:00 on weekdays** and **10:00-11:00 on weekends** (Edison diary data); weekends out-listen weekdays 09:00-23:00 and shift ~1 h later. Content (not volume) divides into Heggli et al.'s five blocks starting ~06:00 / 12:00 / 20:00 / 23:00 / 04:00.
- **Repeat dominates; exploration comes in bursts.** Most plays are of already-known tracks/artists; very few items have long lifetimes and repeat gaps grow before abandonment (Benson et al.). Younger listeners exploit *more*, older listeners discover more unique tracks per stream (Mok et al., 100k Premium users, 4 years) - the opposite of the usual stereotype.
- **The thinnest evidence is exactly what a scheduler most wants: sessions/day, inter-session gaps, pause durations, and zero-listening days.** No primary study publishing those distributions was found. section 5 and the table give derived/estimated ranges and label them [E] - do not present them as measured.

---

## Findings

### 1. Empirical data on real listening sessions

**Dataset anchors**

| Dataset | Scale / definition | What it can and cannot tell you |
|---|---|---|
| Spotify MSSD - Brost, Mehrotra & Jehan, WWW 2019 [S] | 160M sessions, 8 weeks, 3.7M tracks. Session = ≤60 s inactivity between tracks. **Sessions <10 tracks excluded, sessions capped at 20 tracks** | Gold standard for *within-session* behaviour (skips, pauses, context switches). **Useless for session-length distribution** - both tails are truncated by design; its Fig.1 "declining proportion with length + spike at 20" is an artefact of the cap |
| Pandora - Vasiloudis et al., SIGIR 2017 [S] | 4,030,755 sessions, Feb-Apr 2016, random user subset. Session = pause/break **≥30 min** ends it | Best published session-*length* modelling. Distribution "highly skewed to the right, very small number of sessions going all the way up to the cutoff" |
| Last.fm / PMusic - hierarchical session-length paper, arXiv:1803.01440 [S] | Two services | "Mean and median are quite different for the raw data in both datasets… **Weibull distributions give a better fit to user session lengths**, while after a log-transformation, the data can be reasonably modeled via normal distributions" - i.e. log-normal in practice |
| LastFM-1K sessionised analysis [S, weak] | 421,396 sessions | Mean session duration **44.39 min, median 41.33 min**. Treat as ballpark only: secondary arXiv analysis, sessionisation threshold not the MSSD/Pandora one |
| LFM-1b - Schedl 2016 [S] | 120,322 Last.fm users, >1B events; analysed subset 55,149 users | Per-user volume is enormously spread: mean 7,161 events/user, median 5,667, Q1 1,442, Q3 9,738, max 399,210. Any per-user intensity parameter needs a heavy-tailed (log-normal) prior, not a narrow one |

**How much listening per day? (the denominator for sessions/day)**

- IFPI *Engaging with Music 2023* (43,000+ respondents, 16-64, 26 countries): **20.7 h/week listening to music across all formats = 177 min/day** [S]. Audio streaming is **32% of music time** [S] -> **[D] ≈ 6.6 h/week ≈ 57 min/day of audio-streaming** for the average respondent.
- Spotify Ads' "everyday listener" audience page (Spotify user data, July 2025, described by Spotify itself as directional): **1-2 h average listening time per day** [S]. This is a heavier, self-selected segment than the IFPI average - the gap between 57 min and 1-2 h is the light-vs-regular listener spread, and a generator should reproduce it via a per-user intensity draw, not by picking one number.
- Spotify does **not** publish an official per-user minutes average [S, gHacks/IFPI explainer].

**Sessions per day and gaps between sessions - [E], no direct source found.** Dividing the sourced daily totals by the sourced session lengths gives **[D] ≈ 1-3 sessions/day for a regular listener** (e.g. 90 min/day ÷ 45 min ≈ 2), 0-1 for light listeners, 3-5 for heavy/background listeners. This is arithmetic, not a measured distribution - see Could Not Verify. Note the definition trap: with the MSSD's 60-second rule a "session" is a burst of tracks; with Pandora's 30-minute rule the same day yields far fewer, longer sessions. **A generator must pick one session definition and state it** - recommended: ≥30 min of silence ends a session (Pandora convention), because that matches how a playback scheduler experiences start/stop.

### 2. Time patterns ("waves")

**Daily wave - volume [S]**

- Edison *Share of Ear* diaries (US, 13+, music ≈ ¾ of audio time): **weekdays** - ~11 min of music per hour already at 06:00-07:00, roughly flat through the morning, a **dip 12:00-13:00**, **peak 15:00-16:00**. **Weekends** - slower start, steady morning rise, **peak 10:00-11:00**, second peak 14:00-15:00 (14 min/hour). **Weekend hourly listening exceeds weekday from 09:00 to 23:00**; the largest weekday advantage is 07:00-08:00 (commute/school run), the largest weekend advantage 10:00-11:00.
- Park et al. 2019 (765M Spotify plays, 1M users, 51 countries): musical *intensity* (not volume) is **lowest ~03:00, rises 03:00-08:00, then is sustained 08:00-20:00** - consistent with a broad daytime plateau rather than a single sharp peak.

**Daily wave - content blocks [S]** (Heggli et al. 2021, >2B MSSD events, k-means on hourly audio features; five blocks, always in the same order):

| Block | Mode onset | Character |
|---|---|---|
| Morning | 06:00 (sd 0.73 h) | Loudness, valence, energy rising; tempo below mean |
| Afternoon | 12:00 (sd 0.50 h) | Tempo up; **tempo/danceability dip ~14:00** |
| Evening | 20:00 (sd 0.35 h) | Highest tempo, beat strength, danceability |
| Night | 23:00 (sd 1.61 h) | Lowest loudness and tempo |
| Late night / early morning | 04:00 (sd 0.45 h) | Like night, slightly higher energy/valence; most heterogeneous listeners (shift workers, night owls, parties) |

Caveat from the authors: mean tempo differs only 122.3-122.8 BPM between blocks - the blocks differ in the *spread/combination* of features, not in a dramatically different average sound. For a habits generator, use the blocks as **session-start propensity windows**, not as strong content filters.

**Weekday vs weekend [S]**

- Weekend phase delay ≈ **1 h**: Park et al.'s intensity trough moves 03:28 -> 04:28 on weekends ("sleeping in"); Heggli: evening block lengthens, **night onset moves to 03:00 (Fri night) / 04:00 (Sat night) vs 23:00 on weekdays**, late-night onset 05:00 vs 04:00.
- Weekly intensity baseline: **Fri 0.879, Sat 0.883 > Mon-Thu 0.828-0.852 > Sun 0.820** (Park et al.) - Friday/Saturday are the high-energy days, Sunday the lowest.
- Skips are **higher on weekends** than weekdays (Lamere) - see section 3.

**Seasonal [S]**

- Park et al.: relaxing/low-intensity music in **cold, short-day** periods; arousing/high-intensity in **warm, long-day** periods; **absolute day length is the best predictor**, and seasonal variation **shrinks toward the equator** and flips by hemisphere. Mok et al. independently find exploration follows **seasonal cycles**. For a generator: a modest sinusoidal seasonal amplitude on energy/exploration (±5-10% [E] scaling of the sourced qualitative effect - Park et al. publish intensity scores, not a % volume change, so do **not** claim a sourced % seasonal volume swing).

**A usable synthesised hourly wave [E - calibrated to Edison + Heggli + Park, not published as a table].** Share of a day's *session starts*, %:

| Hour | 00 | 01 | 02 | 03 | 04 | 05 | 06 | 07 | 08 | 09 | 10 | 11 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Weekday % | 2.5 | 1.2 | 0.6 | 0.4 | 0.4 | 0.8 | 2.2 | 4.0 | 5.0 | 5.5 | 5.8 | 5.8 |
| Weekend % | 4.0 | 2.2 | 1.2 | 0.7 | 0.5 | 0.6 | 1.2 | 2.2 | 3.5 | 5.5 | 7.5 | 7.5 |

| Hour | 12 | 13 | 14 | 15 | 16 | 17 | 18 | 19 | 20 | 21 | 22 | 23 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Weekday % | 5.2 | 5.2 | 5.5 | **6.5** | 6.2 | 6.0 | 5.8 | 5.5 | 5.2 | 4.8 | 4.2 | 3.6 |
| Weekend % | **7.8** | 7.2 | 6.8 | 6.2 | 5.8 | 5.5 | 5.2 | 5.0 | 4.8 | 4.2 | 3.2 | 1.7* |

*Weekend 23:00-02:00 should in practice be *elevated* on Fri/Sat nights per Heggli (evening block extends to 03:00-04:00); the row above is a Sat/Sun-daytime average - implement Fri-night and Sat-night as separate late tails (shift ~+1-2 h, add mass at 23:00-02:00) rather than using one "weekend" curve. Treat all values as ±30% plausible, not measured.

### 3. Skip behavior

**The headline curve [S]** - Lamere 2014, billions of plays / millions of Spotify listeners, skip = abandoning a track before it finishes:

| Threshold | Cumulative skip probability |
|---|---|
| < 5 s | **24.14%** |
| < 10 s | **28.97%** |
| < 30 s | **35.05%** |
| Before track ends | **48.6%** |

Shape: most skips happen in the first ~20 s; after that a "relatively small but steady" hazard. **Average listener: 14.65 skips/hour ≈ 1 skip every 4 minutes.**

**Definitions matter - reconcile Lamere with the MSSD [S].** The MSSD grades plays as skip_1 (very briefly), skip_2 (briefly), skip_3 (mostly played) and not_skipped (entirety). On that stricter "played in its entirety" criterion, **the non-skip rate is only 34-35%** - i.e. ~65% of plays are *not* completed in full, which is consistent with Lamere's 48.6% once late "mostly played" abandonments are counted as non-completions. A generator should model **three outcomes per track** (early skip / late skip / complete), not a binary.

**By position in session [S].** MSSD: non-skip rate is **flat at 34-35% across all session positions** - position alone barely changes skip propensity. But: **skip rates are higher in longer sessions**, and **the strongest predictor of a track not being skipped is that the previous track was listened to completion** (Brost et al.) - i.e. skips are *autocorrelated / bursty within a session*, which is exactly what a two-state Markov chain captures (section 7). Context switches, by contrast, are **much more likely at the beginning of a session**.

**Session-level skip types [S]** - Meggetto et al. 2021 (CIKM), clustering MSSD sessions, consistent across short/medium/long sessions and varying with day type, time of day and playlist type. Four types (named in Meggetto et al. 2023): **listener** (rarely skips), **listen-then-skip** (settles, then starts skipping - fatigue/boredom), **skip-then-listen** (searches/skips early, then settles - hunting), **skipper** (skips throughout).

**How skips vary across listeners and contexts [S]** (Lamere unless noted):

- Age: teens **>50%**, falling steeply to a **nadir ~35%** for older adults, rising again to ~42% in late-40s/early-50s (Lamere speculates shared family accounts).
- Device: **mobile 51.1% vs desktop 40.1%** - desktop listening is more background/lean-back, mobile more interactive.
- Gender: negligible - female 45.23% vs male 44.75%.
- Time: skips peak **06:00-08:00 and in the evening (~18:00-24:00)**, are lowest overnight/work hours, and are **higher on weekends**.
- Context (Meggetto et al. 2023, MSSD): **shuffle mode and Premium are associated with less skipping**; listening from one's own collection is a distinct context - and per Brost et al., a track started because the previous track finished ("trackdone"/lean-back) is *less* likely to be skipped than an explicitly clicked track.
- A quarter of streamed songs are skipped "within the first couple of seconds" and only half are listened to in their entirety (Meggetto et al. 2021, citing prior skip-profile work) - consistent with Lamere.

### 4. Repeat and loyalty behavior

- **Repeat consumption is the default mode of music** - more repetitive than books/movies (Discovery Dynamics, RecSys 2022 [S]). Benson, Kumar & Tomkins (WWW 2016, multiple consumption datasets incl. music) [S]: **(a) very few items live for a long time** - item lifetimes are heavy-tailed; **(b) the last consumptions of an item show growing inter-arrival gaps**, consistent with rising boredom before abandonment. Their generative model is explicitly three-stage: *temporal model -> novelty model (is this event new?) -> choice model (which known item?)* - a ready-made architecture for a habits generator (section 7).
- **Mere exposure / inverted-U [S]:** for a newly discovered track, interest (replay probability) **rises over the first repetitions, peaks, then declines** with further exposures (Discovery Dynamics, analysing new-release consumption on a major platform). Implement per-track "affinity" as a rise-then-decay curve over play count, not a fixed probability.
- **Exploration vs exploitation over the lifecycle [S]** - Mok et al. 2022 (100,000 US Premium users, 4 years of Spotify data):
 - **Younger listeners (18-24) explore less and exploit known content more; older listeners (55-64) discover more unique tracks per stream** and rotate their repertoire faster. Do not hard-code "young = explorer".
 - Exploration occurs **in bursts, in seasonal cycles, and in exploratory phases** - a user exploring one week is significantly more likely to explore the next (phase persistence -> Markov regime, section 7).
 - **Exploration ≠ diversity: r ≈ 0.15** between new-track seeking and genre diversity. Hence two independent axes and cross-types: *specialist explorers* (constant novelty inside a narrow niche) and *generalist exploiters* (wide genres, rarely anything new).
 - Secondary summary of MLHD/Last.fm turnover work puts the **long-run stable turnover (share of consumption that is new) at ~25% for on-demand music**, converging down from higher early-tenure rates [S, weak - via a literature-review summary; treat the 25% as approximate]. That implies **~70-80% of plays are repeats of previously heard tracks for an established user** [D from that figure].
- **Library/organic vs algorithmic/discovery split [S, qualitative + one hard anchor]:** Anderson et al. 2020 (WWW, Spotify): **organic (user-driven) listening is more diverse than algorithmic listening**, and users who become more diverse over time do so by **shifting away from algorithmic toward organic** listening; higher diversity is strongly associated with conversion and retention. No sourced platform-wide % split (e.g. "x% library / y% algorithmic") was found - any split in the table below is [E]. The MSSD context mix (own collections, editorial playlists, non-personalised contextual, personalised recommendations) confirms all four sources are material, none negligible.

### 5. Breaks and pauses

**Within sessions [S for existence/qualitative direction, E for any numbers]:**

- The MSSD records, per track transition, exactly three pause states: **no_pause / short_pause / long_pause**, plus seek-forward/back counts - but the MSSD paper **publishes no marginal distribution** for them. Any pause-frequency % is therefore [E].
- Meggetto et al. 2023 (CHIIR, MSSD, SHAP/ablation on skip prediction): **a long pause before a play strongly indicates the current track will NOT be skipped; a short pause highly suggests a skip; no pause weakly suggests a skip** - pauses carry intent signal (a long pause ≈ deliberate return/choice; rapid-fire transitions ≈ hunting/skipping).
- Session-boundary conventions *are* the published pause science: **60 s** of inactivity separates tracks-within-a-session in the MSSD; **30 min** of pause/stop starts a new session in Pandora's work (Vasiloudis et al.). A generator should use a **two-level gap model**: inter-track gaps (seconds) vs inter-session gaps (≥30 min).

**Between listening days / zero days - [E], no direct source found.** No study publishing "zero-listening days per week/month for a typical streaming user" was located. Bounds from sourced totals: a user averaging the IFPI audio-streaming ~57 min/day *every* day is a different creature from a user with the same weekly total concentrated in 3-4 days. Product-analytics convention (not music-specific research) treats 30 days of inactivity as churn. The table therefore gives zero-day ranges as **archetype-defining estimates [E]**: near-daily listeners 0-1 zero-days/week, regulars 2-3, occasionals 4-6. Flag these in any downstream UI as modelled, not measured.

### 6. Listener archetypes

No single canonical archetype set exists; the research gives **four orthogonal typologies** that a generator should combine rather than choose between:

1. **Skip-style (session level)** - Meggetto et al.: *listener / listen-then-skip / skip-then-listen / skipper* (section 3). This is a per-session draw, not a permanent trait, though users have a home style.
2. **Exploration style** - Mok et al.: *explorer vs exploiter* × *specialist vs generalist* (independent axes, r≈0.15), plus lifecycle/seasonal phase.
3. **Involvement** - Ter Bogt et al. 2011 (n=997, age 12-29, latent class): **High-Involved 19.7% / Medium-Involved 74.2% / Low-Involved 6.1%** [S]. Even the low group listens frequently and for mood - "low" ≠ absent.
4. **Taste position** - Schedl et al. on LFM-1b: *low / medium / high mainstreaminess* listeners differ hugely in repertoire breadth (in a 1,000-user-per-group sample: 239 vs 496 vs 1,194 distinct artists per user for Low/Med/High mainstreaminess [S]) - mainstream listeners range *wider* across popular artists; niche listeners go deeper per artist.
5. **Session posture** - Vasiloudis et al. / Brost et al.: *lean-back* (long, low-interaction, low-skip, e.g. sleep/focus playlists - note the depressed context-switch rate in capped long MSSD sessions) vs *exploratory/hunting* (constant revision, high skip, short sessions).

**Generator archetypes (synthesis [E] - parameter ranges in section 7 table):** Background Lean-Back · Focused Daily Regular · Repeater / Comfort Exploiter · Explorer / Hunter · Specialist Explorer · Occasional / Weekend Listener · Night Owl. These are combinations of the five typologies above, weighted roughly toward Ter Bogt's involvement distribution (most users are medium-involved regulars).

**The seven personalities, in plain terms (synthesis [E], parameters in the section 7 table):**

- **Background Lean-Back (15%).** Music is on most of the day and rarely touched. Long sessions, low skipping, broad plateau from morning to evening. The roommate who always has something playing.
- **Focused Daily Regular (30%).** The normal listener. Shows up almost every day, two or three sessions, skips at about the population rate, repeats favourites without living on them.
- **Repeater / Comfort Exploiter (20%).** Lives on a small set of loved tracks. Low new-track share, fast repeat intervals, high organic/library share. Comfort first, discovery rarely.
- **Explorer / Hunter (12%).** Always hunting. Short sessions, high skipping, high new-track share, bursts of exploration. Skips are the search method, not a failure.
- **Specialist Explorer (8%).** Deep in one or two genres. High discovery inside the niche, low outside it, longer gaps between sessions.
- **Occasional / Weekend Listener (10%).** Barely there on weekdays, shows up on weekends. Few active days, long breaks, weekend volume several times weekday volume.
- **Night Owl (5%).** The whole wave shifted three to five hours later. Long late sessions, low skipping, peak after 22:00.

### 7. Generative modeling - recommended distributions and parameters

**Model architecture (recommended, following Benson et al.'s three stages + regime switching):**

1. **Per-user draw (once):** archetype -> intensity (log-normal), home skip propensity (Beta), exploration propensity (Beta), chronotype shift (Normal, hours), active-days propensity (Beta).
2. **Per week:** two-state Markov regime {exploit, explore} with sticky transitions (Mok: phase persistence); day-type multipliers (weekend ×~1.1-1.3 volume [E], +1 h phase shift [S]).
3. **Per day:** active-day Bernoulli -> sessions/day (zero-truncated Poisson or Negative Binomial - overdispersed, never plain Poisson for heavy users) -> session start times from the section 2 hourly wave (categorical over 24 h, weekday/weekend tables, + per-user chronotype shift).
4. **Per session:** length in tracks/minutes from **Weibull or log-normal** (see below); posture (lean-back vs hunting) conditioned on time block and archetype.
5. **Per track:** two/three-state Markov chain over {complete, late-skip, early-skip} with previous-track dependence (Brost: previous completion is the top predictor); skip timing from the Lamere cumulative curve; repeat-vs-new Bernoulli (regime-dependent); if repeat, choose from the user's repertoire with recency-weighted (ACT-R/BLL-style or Benson-style) probabilities and growing gaps for ageing items; per-track affinity follows the mere-exposure inverted-U.

**Distribution choices - why:**

| Quantity | Recommended family | Evidence |
|---|---|---|
| Session length (min) | **Weibull (k≈0.8-1.2, per-user) or log-normal (σ≈0.7-1.0)**; truncate 2 min - 6 h | Weibull fits better (Pandora + hierarchical work) [S]; log(session) ≈ Normal [S]; 44% of Pandora users have Weibull k≤1 (hazard falls with elapsed time - "negative aging"), 56% k>1 [S] - so draw k per user around 1, don't fix it |
| Daily listening minutes (per user) | **Log-normal** across users | LFM-1b per-user volumes: mean 7,161 vs median 5,667 events, Q1-Q3 spanning ~7× [S] |
| Sessions/day | **Negative Binomial / zero-truncated Poisson**, conditioned on active day | [E] - overdispersion inferred from volume spread; no direct fit published |
| Inter-session gap (same day) | **Log-normal / Weibull**, median 2-5 h [E] | Only the boundaries are sourced: >60 s = new MSSD burst, ≥30 min = new Pandora session [S] |
| Inter-track gap within session | Mixture: mostly 0-3 s (no pause), short pauses 5-60 s, rare long pauses 1-30 min [E proportions] | MSSD has the three states but no published marginals [S for states]; long pause -> lower next-skip [S] |
| Per-track skip probability | **Beta(α,β) per user**, then Markov modulation within session | Population means sourced (Lamere/MSSD); per-user Beta is the standard conjugate choice [E for α,β values] |
| Skip timing (given a skip) | Empirical piecewise from Lamere: of all plays, 24.14% die <5 s, +4.83 pts by 10 s, +6.08 pts by 30 s, +13.55 pts between 30 s and end [S/D] | Directly the Lamere cumulative curve |
| Repeat interval for a favourite track | **Log-normal in days with a growing-gap multiplier** (each successive gap ×~1.2-1.5 [E]) | Growing inter-arrival gaps before abandonment [S, Benson]; multiplier value is [E] |
| New-track share (turnover) | Beta per user; regime-dependent mean | Stable long-run ~25% for music [S-weak]; bursts/phases [S, Mok] |
| Session-start hour | Categorical (24-bin wave, section 2) + Normal chronotype shift per user | Wave shape [S components / E table]; weekend +1 h shift [S] |
| Active days/week | Beta-Binomial (0-7) per archetype | [E] - no published distribution found |

#### Concrete parameter table for the profile generator

All ranges are **per-user draws** (sample the user's trait from the range, then sample behaviour from the trait). `[S]` sourced · `[D]` derived · `[E]` educated estimate (thin evidence - see flags).

| Trait | Background Lean-Back | Focused Daily Regular | Repeater / Comfort Exploiter | Explorer / Hunter | Specialist Explorer | Occasional / Weekend | Night Owl |
|---|---|---|---|---|---|---|---|
| Population weight [E, anchored to Ter Bogt 19.7/74.2/6.1 involvement split - S] | 15% | 30% | 20% | 12% | 8% | 10% | 5% |
| Active days / week (Beta-Binomial mean) | 5-7 [E] | 5-7 [E] | 4-6 [E] | 4-6 [E] | 3-6 [E] | 1-3 [E] | 4-7 [E] |
| Zero-listening days / week | 0-1 [E] | 0-2 [E] | 1-3 [E] | 1-3 [E] | 1-4 [E] | 4-6 [E] | 0-3 [E] |
| Sessions / active day (NegBin mean) | 1-2 [D/E] | 2-3 [D/E] | 1-3 [D/E] | 2-4 [D/E] | 1-3 [D/E] | 1-2 [D/E] | 1-2 [D/E] |
| Session length, min - LogNormal median (σ 0.7-1.0) or Weibull λ with k 0.8-1.2 [S family] | median 60-120 | median 30-60 | median 30-75 | median 15-45 | median 30-60 | median 20-60 | median 45-120 |
| Daily listening total, min (check vs IFPI ~57 streaming avg [D], Spotify Ads 1-2 h regulars [S]) | 90-240 | 60-150 | 60-180 | 45-120 | 45-120 | 20-90 (active days) | 60-180 |
| Peak window (session-start wave centre) [S blocks] | 08:00-20:00 plateau | 07-09 + 15-19 | 12:00 + 19-22 | 18-24 | 19-24 | Sat/Sun 10-15 | 22:00-03:00 |
| Chronotype shift vs population wave | 0 h | −0.5-0 h | 0-+0.5 h | +0.5-1 h | +0.5-1 h | weekend +1 h [S] | +3-5 h [E] |
| Per-track early-skip prob. (<30 s) - Beta mean (population 35.05% [S]) | 0.10-0.25 | 0.25-0.40 | 0.15-0.30 (low on favourites, high on new) | 0.40-0.60 | 0.35-0.55 | 0.25-0.45 | 0.15-0.35 |
| Per-track any-skip prob. (before end) - Beta mean (population 48.6% [S]; MSSD full-play only 34-35% [S]) | 0.25-0.40 | 0.40-0.55 | 0.30-0.50 | 0.55-0.70 | 0.50-0.65 | 0.40-0.60 | 0.30-0.50 |
| Skips / hour (population 14.65 [S]) | 4-9 [D] | 10-16 [D] | 6-12 [D] | 16-25 [D] | 14-22 [D] | 10-18 [D] | 6-12 [D] |
| Home skip-style (Meggetto types [S]) | listener | listener / listen-then-skip | listener | skipper / skip-then-listen | skip-then-listen | listen-then-skip | listener |
| New-track share of plays (turnover) - exploit regime | 0.05-0.15 [E] | 0.10-0.25 [E] | 0.03-0.12 [E] | 0.25-0.45 [E] | 0.30-0.50 (within 1-2 genres) [E] | 0.10-0.30 [E] | 0.10-0.25 [E] |
| New-track share - explore regime (bursts [S, Mok]; long-run music turnover ~25% [S-weak]) | 0.15-0.30 | 0.25-0.40 | 0.10-0.25 | 0.45-0.65 | 0.50-0.70 | 0.25-0.45 | 0.20-0.40 |
| Explore-regime weekly persistence (Markov stay-prob.) | 0.55-0.70 [E] | 0.60-0.75 [E] | 0.50-0.65 [E] | 0.65-0.85 [E] | 0.65-0.85 [E] | 0.50-0.70 [E] | 0.55-0.75 [E] |
| Repeat: share of plays from top-20 tracks [E, direction S - heavy-tailed lifetimes, Benson] | 30-50% | 25-40% | 45-65% | 10-25% | 20-35% | 25-45% | 30-50% |
| Repeat: same-track replay within session prob. | 0.02-0.06 [E] | 0.03-0.08 [E] | 0.08-0.20 [E] | 0.01-0.05 [E] | 0.03-0.10 [E] | 0.03-0.10 [E] | 0.04-0.10 [E] |
| Repeat interval for a current favourite (LogNormal median, days; gaps grow ×1.2-1.5 per cycle [E multiplier, S direction]) | 2-7 d | 1-4 d | 0.5-3 d | 3-14 d | 2-10 d | 3-14 d | 1-7 d |
| Organic/library share of plays (vs algorithmic/editorial) [E - only direction is S, Anderson 2020] | 40-60% | 55-75% | 70-90% | 45-65% | 60-80% | 40-60% | 50-70% |
| Inter-track pause: P(long pause >60 s) per transition [E] | 0.10-0.20 | 0.05-0.12 | 0.05-0.12 | 0.02-0.08 | 0.03-0.10 | 0.05-0.15 | 0.08-0.18 |
| Inter-session gap, same day (LogNormal median) [E] | 3-6 h | 2-5 h | 2-5 h | 1.5-4 h | 2-5 h | 4-8 h | 3-6 h |
| Long break: P(gap ≥7 days in a month) [E] | 0.05-0.15 | 0.10-0.25 | 0.10-0.25 | 0.15-0.35 | 0.20-0.40 | 0.50-0.80 | 0.10-0.30 |
| Weekend volume multiplier vs weekday | 1.0-1.2 [E] | 0.9-1.2 [E] | 1.0-1.3 [E] | 1.1-1.4 [E] | 1.0-1.3 [E] | 2.0-4.0 [E] | 1.1-1.4 (Fri/Sat late tail [S]) |
| Seasonal amplitude (energy/exploration, sinusoidal, peak in long-day season [S direction, Park]) | ±5% [E] | ±5-10% [E] | ±0-5% [E] | ±10-15% [E] | ±5-10% [E] | ±5-10% [E] | ±0-5% [E] |

**Global (archetype-independent) parameters to hard-code from sources:**

- Skip timing, conditional on a play: P(skip <5 s)=0.2414, P(<10 s)=0.2897, P(<30 s)=0.3505, P(before end)=0.486 [S, Lamere]. In MSSD-style grading, target a full-play rate of 0.34-0.35 [S].
- Skip Markov modulation: after a completed track, multiply next-track skip odds by ~0.6-0.8 [E magnitude, S direction - previous completion is the strongest non-skip predictor]; after a skip, multiply by ~1.2-1.5 [E] (skip bursts / Meggetto skipper runs).
- Mobile vs desktop: if the generator models device, mobile skip prob. ×~1.27 relative to desktop (51.1/40.1) [D from S]; teen users: use the top of every skip range (>50% any-skip [S]).
- Context-switch probability: highest at session positions 1-3, decaying thereafter [S direction, Brost]; long lean-back sessions (sleep/focus) have markedly lower switch rates [S].

---

## Could not verify

- **Sessions per day, inter-session gap distributions, and zero-listening days per week/month: no primary published distribution was found** in Spotify research, MSSD analyses, Last.fm dataset papers, or IFPI/Edison reports. All such numbers in the table are [D]/[E] and must not be cited as measured.
- **Pause marginals:** the MSSD records no/short/long pause per transition but neither the dataset paper nor the follow-ups located publish the proportions; Meggetto et al. 2023 gives only the *direction* of the pause->skip relationship.
- **Library vs algorithmic % split:** Anderson et al. 2020 establishes direction (organic more diverse; diversification = shifting to organic) but no platform-wide share was found.
- **Session-length mean/median in minutes for Spotify itself:** Spotify publishes none; the 44.4/41.3 min LastFM-1K pair comes from a secondary analysis with unclear sessionisation - the weakest source in this report. Pandora's paper normalises its axis for confidentiality, so its Weibull *shape* findings are solid but its *scale* is not recoverable.
- **Lamere's skip data are from 2014** (billions of plays, blog publication, not peer-reviewed). They remain the only platform-wide skip-timing curve published and are consistently re-cited (Meggetto et al. 2021: "a quarter skipped within the first couple of seconds, only half listened to in entirety"), and the MSSD (2018 data) corroborates the overall magnitude - but exact percentages may have drifted since.
- **Seasonal *volume* change:** Park et al. measure affective *intensity*, not listening volume; no sourced % seasonal volume swing exists in the sources found.
- The 2025 K-Means session-segmentation paper (8,881 Kaggle sessions, skip means ~2%) uses an incompatible skip definition and was **not** used for any number in the table.

## Sources

All read 2026-12-07. "Verified live" = opened and read in the research browser; "index" = search-index extract.

1. Brost, Mehrotra & Jehan (2019), *The Music Streaming Sessions Dataset*, WWW '19 - https://storage.googleapis.com/arxiv-dataset/arxiv/arxiv/pdf/1901/1901.09851v2.pdf - **verified live**. 160M sessions, session/skip/pause/context-switch definitions and analyses (section 1, section 3, section 5).
2. Lamere (2014), *The Skip*, Music Machinery (Spotify/Echo Nest) - https://musicmachinery.com/category/spotify-2/page/3/ - index, corroborated by https://www.hypebot.com/new-data-reveals-almost-25-of-people-skipping-song-within-5-seconds/ and https://www.creativelive.com:443/blog/one-button-changed-how-listen-to-music - skip curve, 14.65 skips/h, age/device/gender/time splits (section 3).
3. Vasiloudis, Vahabi, Kravitz & Rashkov (2017), *Predicting Session Length in Media Streaming*, SIGIR '17 (Pandora) - https://overfitted.cloud/pdf/1708.00130 - **verified live**. 4,030,755 sessions, 30-min session rule, Weibull, 44% k≤1 (section 1, section 7).
4. *Hierarchical Modeling and Shrinkage for User Session Length Prediction in Media Streaming*, arXiv:1803.01440 - https://ar5iv.labs.arxiv.org/html/1803.01440 - index. Weibull > other fits; log-length ≈ Normal; mean≫median (section 1, section 7).
5. Heggli, Stupacher & Vuust (2021), *Diurnal fluctuations in musical preference*, Royal Society Open Science - https://pmc.ncbi.nlm.nih.gov/articles/PMC8580447/ - **verified live**. Five time blocks, onsets, weekend shifts (section 2).
6. Park, Thom, Mennicken, Cramer & Macy (2019), *Global music streaming data reveal diurnal and seasonal patterns of affective preference*, Nature Human Behaviour - https://minsu-park.github.io/publications/affective_preference_nhb_2019.pdf - index; summary https://as.cornell.edu/news/streaming-chill-vibes-spotify-data-says-season-reason - 765M plays, diurnal/seasonal/weekday effects (section 2).
7. Edison Research, *Share of Ear* weekday/weekend music listening (2022) - https://news.radio-online.com/cgi-bin/rol.exe/headline_id=n42929 - index. Weekday peak 15-16h, weekend peak 10-11h, weekend > weekday 09-23h (section 2).
8. Meggetto, Revie, Levine & Moshfeghi (2021), *On Skipping Behaviour Types in Music Streaming Sessions*, CIKM '21 - https://strathprints.strath.ac.uk/78436/1/Meggetto_etal_CIKM2021_On_skipping_behaviour_types_in_music_streaming_sessions.pdf - index. Four skip types (section 3, section 6).
9. Meggetto et al. (2023), *Why People Skip Music?*, CHIIR '23 - https://ar5iv.labs.arxiv.org/html/2301.03881v1 - **verified live** (partial). Pause->skip directions, shuffle/Premium effects, skip-type names (section 3, section 5).
10. Mok, Way, Maystre & Anderson (2022), *The Dynamics of Exploration on Spotify*, ICWSM - https://lacuna.tiptreesystems.com/work/the-dynamics-of-exploration-on-spotify and abstract https://aaai.org/papers/00663-19324-the-dynamics-of-exploration-on-spotify/ - index. Age/exploration, bursts, r≈0.15 (section 4, section 6).
11. Anderson, Maystre, Mehrotra, Anderson & Lalmas (2020), *Algorithmic Effects on the Diversity of Consumption on Spotify*, WWW '20 - https://www.cs.utoronto.ca/~ashton/pubs/alg-effects-spotify-www2020.pdf - index. Organic vs algorithmic (section 4).
12. Benson, Kumar & Tomkins (2016), *Modeling User Consumption Sequences*, WWW '16 - https://www.cs.cornell.edu/~arb/papers/sequences-www2016.pdf - index. Heavy-tailed lifetimes, growing gaps, 3-stage model (section 4, section 7).
13. *Discovery Dynamics: Leveraging Repeated Exposure for User and Music Characterization*, RecSys '22 - https://arxiv.org/html/2210.16226 - index. Mere-exposure inverted-U (section 4).
14. Ter Bogt et al. (2011), *Moved by music: A typology of music listeners*, Psychology of Music - https://www.academia.edu/40864368/Moved_by_music_A_typology_of_music_listeners - index. 19.7/74.2/6.1% involvement classes (section 6).
15. Schedl (2016) LFM-1b / Zangerle et al. - http://www.cp.jku.at/people/schedl/Research/Publications/pdf/zangerle_umap_2018.pdf - index. Per-user volume spread; mainstreaminess groups (section 1, section 6).
16. IFPI, *Engaging with Music 2023* - reported at https://www.ghacks.net/2023/11/30/how-to-see-your-average-spotify-listening-time/ - index. 20.7 h/week all formats; audio streaming 32% of music time (section 1).
17. Spotify Ads, *The Everyday Listener* audience page - https://ads.spotify.com/en-CA/audiences/the-everyday-listener/ - index. 1-2 h/day, "directional" per Spotify (section 1).
18. LastFM-1K session analysis (weak provenance, ballpark only) - http://arxiv.cnoctave.top/pdf/2606.00125 - index. Mean session 44.39 min, median 41.33 min (section 1).

