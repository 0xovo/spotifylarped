# Spotifylarped - Risk and Rules Research

> Short version: automated looping breaks Spotify's artificial-streaming rules. Plays can be cleaned and accounts can be suspended. Nothing in these docs makes that safe, and no promise is made that anyone will not get banned.

## Summary - bottom line

**Risk assessment: HIGH and irreducible. As described, the app is not compliant with Spotify's written rules, and no scheduling trick makes it compliant.**

Spotify's User Guidelines and Developer Policy do not ban only commercial royalty farms. They ban, in almost identical words, *artificially increasing play counts by any bot, script or other automated process, or any other means* - with no exception for "it's my own account," "the tracks really play in full," "nobody is being paid," or "I only want to change my own Wrapped." Spotify's artist guidance goes further and names the exact Spotifylarped pattern - fans "inorganically streaming your music on loop," using automated processes, sharing "supposed tactics around how to avoid detection like … making volume adjustments, or utilizing extra accounts" - and says those tactics "are broadly captured by our artificial streaming detection systems and can result in penalties."

That does **not** mean every user who loops will be banned. Enforcement in the public record is heavily weighted toward (a) artists/distributors whose tracks get royalties withheld, counts cleaned, playlist/chart correction and per-track fees, and (b) rare listener-account disables for "unusually high streaming activity." There is one well-documented listener case of exactly the sleep-loop pattern (below, section 3) and a contradictory community answer saying heavy repeating is fine (section 3). The realistic worst cases for a Spotifylarped user, in order of likelihood, are:

1. **The plays simply don't achieve the goal** - confirmed artificial streams are cleaned from public numbers daily, earn no benefit, and Spotify may filter anomalous listening out of charts/recommendations; Wrapped methodology is Spotify-controlled and can change.
2. **The chosen artists are harmed** - their tracks can be flagged for artificial streaming through no fault of their own, with royalties withheld and distributor fees/warnings. This is the opposite of supporting a favourite artist.
3. **The listener account is warned, restricted or disabled** - documented, but uncommon in public reporting at ordinary-listener scale.
4. **The developer app / API access is revoked** - the Developer Policy expressly allows revocation for policy breach, and the app as described breaches section II.2 on its face.

The specification in section 6 is therefore a **harm-reduction ceiling, not a safe harbour**: it keeps total automated volume inside the range of a heavy-but-plausible human listener, uses only official playback routes, and hard-stops on any warning. Even followed perfectly, it cannot deliver a 100,000-minute Wrapped year on automation alone (see the arithmetic in section 6.1) - and the app must say so, honestly, on its first screen.

All web sources were read on 2026-12-07. "Verified live" below means fetched in full via the research browser; "index" means search-result text only.

---

## Findings

### 1. What Spotify's Terms, Developer Policy and Platform Rules actually say

#### 1.1 User Guidelines - the clause that governs listeners (verified live)

Spotify User Guidelines, https://www.spotify.com/sz/legal/user-guidelines/ :

> Violating the User Guidelines or Platform Rules "may result in removal of any content or material you've contributed to the Services and/or termination or suspension of your account."

Prohibited "for any reason whatsoever":

> **section 5.** "'crawling' or 'scraping', whether manually or by automated means, or otherwise using any automated means (including bots, scrapers, and spiders), to view, access or collect information…"

> **section 8.** "artificially increasing play counts or follow counts, artificially promoting Content, or other manipulation including by (i) using any bot, script or other automated process, (ii) providing or accepting any form of compensation (financial or otherwise), or (iii) any other means;"

> **section 1** also bans reverse-engineering, and **section 13** bans sharing your password / using another person's credentials.

Note the structure: section 8 is not limited to increasing *someone else's* counts, to paid work, or to royalty fraud. "Play counts" includes the plays that feed Wrapped top-artist/top-song rankings (Wrapped ranks top songs/artists by stream count - section 5 below). An app whose purpose is to raise those counts by an automated process falls inside the literal text.

#### 1.2 Terms and Conditions of Use (verified live)

Terms and Conditions of Use, last updated November 10, 2026, https://www.spotify.com/mt/legal/end-user-agreement/ :

- Access is a "limited, non-exclusive, revocable permission to make **personal, non-commercial use** of the Spotify Service and the Content."
- "You agree to abide by the Spotify User Guidelines and the Platform Rules and not to use the Spotify Service, the Content, or any part thereof in any manner not expressly permitted by the Agreements."
- The Terms incorporate the User Guidelines / Platform Rules by reference, so a section 8 violation is a Terms violation.

#### 1.3 Developer Policy - the clause that governs the app itself (verified live)

Spotify Developer Policy, effective 15 May 2025, https://developer.spotify.com/policy :

> **section I.3** "Don't build or distribute an SDA which violates the Spotify user guidelines. Don't break the law or encourage or enable others to do so."

> **section II.2 Artificial manipulation.** "Don't artificially increase, or claim to artificially increase, play counts, follow counts or otherwise manipulate the Spotify Service. This includes: (i) using any bot, script or automated process; (ii) by providing any compensation (financial or otherwise); and (iii) any other means."

Other developer clauses relevant to Spotifylarped:

- **section IV.1** "Streaming of music sound recordings through the Spotify Platform shall only be made available to subscribers to the Premium Spotify Service." - Any Web-API playback-control design is Premium-only in practice.
- **section VII.3.4** "Your access to the Spotify Platform may be revoked if the review process indicates that your SDA breaches our terms and policies."
- **section VI.2 (naming)** "the name should not begin with 'Spot' or be confusing in sound or spelling to Spotify" and must not imply endorsement. **"Spotifylarped" itself breaches this naming guidance** - it begins with "Spoti…" and embeds the Spotify mark. Rename before any Developer Dashboard registration (e.g. a name that does not start with "Spot"/"Spoti" and does not contain "Spotify").
- section III also prohibits, among other things, segueing/mixing/overlapping Spotify Content (section III.7) - so no crossfade-into-next-track tricks that overlap content - and building an SDA that merely replicates a core Spotify experience without independent value (section III.11).

#### 1.4 Platform Rules - mostly not the operative document (verified live)

Spotify Platform Rules, https://www.spotify.com/platform-rules/plain/ , are principally *content* rules (dangerous, deceptive, sensitive, illegal content). They contain no separate artificial-streaming clause. Their enforcement section is still relevant: Spotify enforces "using a combination of technology and human review… automated tools that rely on a combination of signals," and "Repeated or egregious violations may result in accounts being suspended and/or terminated." Do not cite the Platform Rules as if they authorise or forbid looping - the operative texts are the User Guidelines section 8 and Developer Policy section II.2.

#### 1.5 Spotify for Artists - artificial streaming page (verified live)

https://artists.spotify.com/artificial-streaming and the support version https://support.spotify.com/la/artists/article/third-party-services-that-guarantee-streams/:

> "An artificial stream is a stream that doesn't reflect genuine user listening intent, including any instance of attempting to manipulate Spotify by using automated processes (e.g. bots or scripts)."

> "We conduct daily cleaning to ensure artificial streams are removed from public numbers in the Spotify app… Public metrics in the Spotify app - an artist's monthly listener count or a track's all-time stream count - are always adjusted to remove confirmed artificial streaming."

> "When we identify confirmed cases of artificial streaming or stream manipulation, we take actions that include the withholding of associated royalties, the correction of public streaming numbers, and measures to ensure the artist or song's popularity is accurately reflected in our charts… we may remove tracks from Spotify playlists. Spotify also charges labels and distributors per track when flagrant artificial streaming is detected on their content." (Charge introduced 1 April 2024, "only applied for very high rates of artificial streaming per track.")

> Distributors, on monthly reports from Spotify, "may take actions like issuing warnings, applying a penalty fee, or, in flagrant or repeated cases, removing your content from streaming services or suspending your account."

And the FAQ that most directly describes Spotifylarped's user:

> "**Fans inorganically streaming your music on loop or attempting to manipulate Spotify by using automated processes (e.g. bots or scripts) is behavior that you should actively discourage**… you should not encourage or support coordinated efforts from fans to stream your music inauthentically (e.g. **sharing supposed tactics around how to avoid detection like streaming from certain playlists, making volume adjustments, or utilizing extra accounts within a Spotify Premium plan (such as Family or Duo) to exclusively stream a track). These tactics are broadly captured by our artificial streaming detection systems and can result in penalties.**"

Reporting in MusicTech, https://musictech.com/news/industry/spotify-artists-should-discourage-fans-who-inorganically-stream/?ref=songsbrew.com, and Music Ally's bulletin confirm this FAQ wording and Spotify's launch of the education centre. This matters for the project itself: **a README that advertises "human-like, undetectable" scheduling is, in Spotify's own framing, sharing detection-avoidance tactics.**

**Conclusion for Q1:** There is no "personal use / no royalties motive" carve-out in any of the four documents. Full-track, real playback through official routes removes the *fake-stream / ripping / unofficial-client* problems, but it does not remove the *automated artificial increase* problem, which is the core of the app.

### 2. How Spotify detects artificial / bot-like streaming - what is publicly known

**Threshold fact: Spotify does not publish its detection system.** The Artists page says only that it puts "significant engineering resources and research into detecting, mitigating, and removing artificial streaming activity" and cleans daily (index, support page above). The Community moderator on muted streams says explicitly Spotify "won't be able to share the exact info on how streams are counted in order to prevent manipulation" (verified live, section 4.4). Everything below is therefore (a) signals Spotify itself tells artists to watch for, or (b) consistent inference from distributor guidance, industry working groups and enforcement reporting - **not** a leaked specification. Treat any source claiming exact thresholds (e.g. "18 hours/day", ">10% volume") as unverified: those specific numbers appear only in a *user-submitted Community idea* proposing a Wrapped dinner-invite anti-cheat filter, http://community.spotify.com/forum/en/discussion/7564800/spotify-wrapped-top-5-listeners-artist-dinner-invite-double-opt-in - it is a fan proposal, not Spotify policy, and must not be quoted as a rule.

| Signal family | What is publicly supported | Source quality |
|---|---|---|
| Sudden spikes / drop-offs, unexplained source or geography | Spotify tells artists abnormal activity looks like "a sudden unexplained spike in streams from a location where your tracks haven't previously been active, or an unexpected spike followed by an immediate drop" | Spotify Artists page, verified live |
| Looping / abnormal repetition | Industry fraud taxonomy lists "Looping / Abnormal Listening Patterns: Unnatural repetition or very short-track abuse designed to exploit payment thresholds" as a distinct fraud type; also "Bot/Farm Streaming: Automated or coordinated accounts, devices or scripts generating plays with no genuine listener" | AIM / IMPALA / WIN International Streaming Fraud Working Group, https://associates.aim.org.uk/hc/en-gb/categories/360003484778 |
| Behavioural pattern analysis: bursts, no saves/follows/playlist adds, plays clustered just past 30 s, identical sessions across accounts, accounts with no other activity | Distributor-facing guides summarise these as the patterns flagged; the 30-second clustering point is specific to royalty bots that play 31-33 s then skip - the opposite of full-track play | Dynamoi, https://dynamoi.com/learn/ai-music-distribution/spotify-fake-streams-penalty - secondary, inferred, not Spotify-published |
| 100% completion, only-specific-content, time-of-day inconsistency | "unusual play-through rates (100% completion on every stream)… time-of-day patterns inconsistent with normal listening, and accounts streaming only specific content repeatedly" | Dynamoi policy summary, https://dynamoi.com/learn/playlist-spitching/spotify-artificial-streaming-policy - actual URL: https://dynamoi.com/learn/playlist-pitching/spotify-artificial-streaming-policy |
| No-skip / no-interaction robotic behaviour, same IP/device, repeated same track | "a lack of natural interaction (e.g. no skipping or varying listening habits) can signal potential bot activity… large volumes from the same IP… device fingerprinting" | Yona Marie summary of industry practice, https://yonamariemusic.com/yona/blog/812/how-does-spotify-fight-back-against-bot-plays - secondary |
| Listening-pattern + device/IP/account fingerprinting combined | "Spotify tracks usage behaviour… across devices, locations & sources… clusters of sessions that appear the same mechanically… looping one track repeatedly… especially 24/7 behaviour… many accounts from same IP blocks… emulated devices or abnormal client behaviour" | PromoSound, https://promosoundgroup.net/blogs/news/how-does-spotify-detect-fake-streams-what-artists-need-to-know - secondary |
| Account / device / skip-rate / volume combination, not a single threshold | IFPI-reporting summary: detection should "combine account age, geography, device signals, playlist behavior, skip rates and unusual volume rather than relying on one threshold"; fandom can produce strange patterns (e.g. BTS releases), so context matters | PCN Mobile summary of IFPI Global Music Report 2026, https://pcnmobile.com/how-music-companies-can-secure-releases-royalties-and-fans/ |
| Human review before takedown (content side) | Platform Rules: technology + human review; a distributor summary notes suspected manipulation "is always reviewed by a human before any content is taken down" (YouTube context in that source - do not over-extend to listener accounts) | Platform Rules, verified live; Revocle, https://www.revocle.com/help/fake-streams |

Applied to the mission's list: **identical repeated loops, 24/7 playback, never skipping, never pausing, same track order, and single-purpose accounts are all in the publicly described signal set. Single device and a consistent home IP are, by contrast, normal human traits** - the farm signal is *many accounts* sharing IP/device, not one account consistently using its own device. **Session length and total daily volume** matter as plausibility: Spotify Ads states the average listener averages **1-2 hours per day** (Spotify user data, July 2025), https://ads.spotify.com/en-CA/audiences/the-everyday-listener/. A 5+ hour/day, every-day, overnight-only pattern is an outlier against that baseline even before any loop analysis. **Volume patterns** are named by Spotify only as a *fan tactic to discourage* ("making volume adjustments"), not as a published detection input - see section 4.4 for the contradictory counting evidence.

Commercial-scale contrast: the Michael Smith case (DOJ, summarised at https://whosung.com/guides/michael-smith-ai-streaming-fraud-case/ ) - up to 10,000 bot accounts at once, billions of plays spread thinly across hundreds of thousands of AI tracks to avoid per-track anomalies, $8,091,843.64 forfeiture and an 18-month sentence on 6 Oct 2026 - shows (i) platforms/DOJ treat *spreading plays thin to evade per-track thresholds* as fraud, not as a loophole, and (ii) that case is royalty fraud with fake accounts, a different risk category from a single real listener account. Do not use it to predict a listener ban, and do not use its evasion design as a template.

### 3. Have users been warned / restricted / banned for self-looping their *own* listening?

**Short answer: yes, at least one documented listener-account disable matches the sleep-loop pattern almost exactly; no, there is no public evidence of a mass or routine practice of banning ordinary fans for heavy repeating, and the public record is thin, old and contradictory. Distinguish three buckets:**

**Bucket A - Listener account disabled for high-volume repetitive listening (the on-point case).**
Spotify Community, "Account disabled", https://community.spotify.com/t5/Accounts/Account-disabled/m-p/387350/highlight/true (verified live; posts from 2013, case #00671334). The user quotes Spotify's email verbatim:

> "We're writing to let you know that your Spotify account has been disabled because we have detected unusually high streaming activity on the account. This means that one or more individual tracks or artist have been streamed an unusually large number of times… Any paid subscription has been cancelled."

The user's explanation: "we leave the ipod playing each night for my little one so he sleeps through the night" - i.e. unattended overnight looping, not a royalty farm, not paid promotion. Spotify offered an appeal-by-reply ("if you believe that this has happened in error, please reply… it will be investigated further"). Caveats: 2013, single self-reported case, no published threshold, and enforcement has changed repeatedly since. It proves the *mechanism and wording* exist for listener accounts, not that it is common in 2026.

A later Community moderator comment lists, among patterns that "may lead to an account getting blocked… VPN usage and excessive streaming, for example" - https://community.spotify.com/forum/en/discussion/comment/6753764 - again confirming "excessive streaming" as a named block reason without giving a threshold.

**Bucket B - Community reassurance that repeating alone is fine (contradictory, weak authority).**
"Can I be banned for listening a song repeatedly?", https://community.spotify.com/forum/en/discussion/comment/5517993 (verified live, published 2023-03-08). A user reports 7,000+ plays of a single over a few months, listening "whenever I have my Spotify Desktop on, which is 2/3rds of a day most of the time," aiming to be a top 0.0001% listener, and asks about not "*really* listening." The accepted answer (a Community contributor, expressly not shown to be a Spotify employee) says: "listening to an artist for such a long time will not get your account in any trouble. It will affect your recommendations as usual." Another commenter reports a song and half a playlist "going gray" after ~50 plays in a row in a day - an anecdotal playback restriction, not a ban. **Report both A and B: Spotify has never publicly reconciled them, and neither is a policy statement.**

**Bucket C - Enforcement that is well documented, but lands on artists/distributors, not listeners.**
This is the bulk of the modern record: royalties withheld, public counts cleaned daily, charts corrected, tracks removed from playlists, per-track charges to labels/distributors since 1 April 2024, and distributor warnings/fees/removal/suspension of the *artist's* account in flagrant or repeated cases (Artists page, verified live; distributor practice summarised at https://thedebutroom.com/promotion/spotify-bots-and-fake-streams/ , index - TuneCore passes on €10/track/month, CD Baby ~$10-11, DistroKid warns of removal/unpaid royalties/account closure). A small artist in the muted-streams Community thread (verified live) reports DistroKid removed their songs after ~12 people listened heavily (30,000 streams / 1,200 listeners) - self-reported, unverified, but it illustrates the collateral risk to the very artists Spotifylarped users favour.

Also distinct and **not** self-looping: Spotify's 2018 "abnormal activity" emails disabling *unauthorised/modified apps*, warning that repeated use could lead to suspension/termination (IBTimes India, https://www.ibtimes.co.in/how-unblock-spotify-account-after-receiving-abnormal-activity-email-762860 ). Relevant to client choice (section 4.5), not to listening volume.

**Conclusion for Q3:** No concrete, recent (2024-2026), independently verified case was found of a listener banned *solely* for looping their own favourites for Wrapped. The honest statement is: one old, on-point disable exists; "excessive streaming" is a named block reason; routine documented enforcement is against streams/artists/distributors; absence of recent listener cases is not evidence of safety, because Spotify does not publish listener-enforcement statistics.

### 4. Design choices that make playback resemble ordinary human listening - and their limits

Framing required by section 1.5: Spotify treats *sharing detection-avoidance tactics* as part of the violation. The choices below are therefore presented as **plausibility / harm-reduction defaults for a personal listening scheduler** (the same defaults a legitimate "play my favourites while I wind down" app would use), not as a guarantee of non-detection. Any choice whose *only* purpose is to deceive a detector should be omitted from the product.

#### 4.1 Full-track plays vs partial plays
- **Use full-track plays as the default.** Bot signature in the public literature is the opposite: plays cut at 31-33 seconds to harvest the royalty threshold (Dynamoi). Full plays are also what Spotify's Community moderator recommends: "if you'd like to support your favorite artist, we recommend listening to their tunes in full" (verified live).
- A 100%-completion, 100%-of-the-time pattern is itself listed as unusual ("100% completion on every stream" - Dynamoi). Humans skip. A small, bounded skip behaviour (section 6) is more plausible than either extreme - but do not engineer skips *at* the 30-second boundary; that recreates the bot signature.

#### 4.2 Session lengths, daily caps, breaks, silent days
- Anchor to the human baseline: average 1-2 h/day (Spotify Ads); IFPI's all-format music average is 20.7 h/week (~177 min/day) (summarised at https://www.ghacks.net/2023/11/30/how-to-see-your-average-spotify-listening-time/ ). Automated listening that *adds* several hours on top of a user's genuine listening every single day is, by construction, an outlier.
- Therefore: short sessions (under ~90 minutes), real breaks between them, a hard daily automated cap, and regular full silent days are the single highest-value design decisions - more important than shuffle cleverness. 24/7 or all-night-every-night playback is the pattern in both the farm literature and the Bucket-A disable case.
- **Sleep behaviour:** model it on Spotify's own sleep-timer idea - a single night session that *stops* after 45-120 minutes, not one that runs until morning. An 8-hour unattended loop is the documented disable pattern (section 3, Bucket A).

#### 4.3 Rotation: shuffled, weighted, no fixed loops
- Never use repeat-one, repeat-context in a fixed order, or the same starting track. Use shuffle-without-replacement "bags" over the whole pick pool, weighted by the user's own ranking but dampened so the #1 pick does not dominate (see section 6).
- Enforce spacing: no track repeats within a window of tracks/minutes, cap plays per track and per artist per day, and include occasional *album-coherent* blocks (play most of an album in order) - because Wrapped's album ranking itself requires breadth: an album qualifies only if the user "listened to at least 70% of tracks or 15 tracks" (Wrapped page, verified live). Looping two tracks from an album will not produce a top album.
- Mix in genuine listening: the app must **never pause, override or compete with** the user actually listening, and should count the user's own organic plays toward the target first. Sessions should also include a minority share of the user's broader library (liked songs / recent genuine listening), because "accounts streaming only specific content repeatedly" is a named suspicious pattern (Dynamoi). Do not auto-like, auto-save, auto-follow or auto-add to playlists to fake engagement - that is separately "artificially increasing follow counts" / engagement manipulation under the same clauses.

#### 4.4 Volume and mute - unresolved, so design conservatively
Evidence conflicts and must be reported as such:
- Community moderator (2025, verified live): Spotify won't share exact counting "to prevent manipulation," but "a stream counts when someone listens to a track for 30 seconds or more… playing a song for at least 30 seconds if your browser is muted should count as a stream." Older moderator statements quoted second-hand say "the app does not have the capabilities to track volume levels on the hardware it's running, so the mute will not affect the stats" (TechPenny, https://techpenny.com/does-spotify-count-muted-streams-we-checked/ ).
- Other secondary sources assert the opposite: "Spotify doesn't count streams that are muted. It only counts streams played with the lowest possible volume after mute" (TechJunkie, https://www.techjunkie.com/view-downloads-plays-song-spotify/ , index; similar in TechCult and MusoSoup).
- Spotify's Artists page lists "making volume adjustments" among fan detection-avoidance tactics that "can result in penalties" (verified live) - i.e. whatever the counting truth, *gaming* volume is a named bad behaviour.
**Design consequence:** do not mute, do not set volume to 0, and do not advertise muted overnight playback as a feature. Play at a low but real, audible volume through a real output on the user's own device (Web API volume in a normal low range, section 6), and tell users that if they need silence, they should not run the session - a silent room requirement and a counting requirement cannot both be guaranteed.

#### 4.5 Device, IP and client route
- **One account, one primary device, home network.** Consistency is human; account/device/IP churn, VPNs/proxies, datacentre IPs and many-accounts-per-device are the farm signals (PromoSound/Yona Marie, index; Community moderator lists VPN usage as a block pattern). Never offer multi-account, Family/Duo extra-account, or "use a second account to double minutes" features - Spotify names extra-account streaming explicitly (Artists page, verified live).
- **Official routes only, in this order:** (1) the official Spotify desktop/mobile app as the actual player; (2) the official Web API Player endpoints controlling that app / a Spotify Connect device (start/resume, pause, skip, transfer, shuffle, volume - Premium required, an active Connect device required); (3) the official Web Player as the controlled device. This keeps playback, DRM, ads (Free) and telemetry entirely Spotify's own.
- **Do not use librespot or any reverse-engineered client as the player.** Librespot's own project line, as packaged downstream, is: "Using this code to connect to Spotify's API is probably forbidden by them. Use at your own risk" (https://hex.pm/packages/nbpr_librespot/0.8.0/files ); librespot-python's disclaimer warns "this library is not like Spotify approved. Therefore, the worst that can happen is that you will be banned from Spotify". That is an independent, avoidable risk stacked on top of the listening-pattern risk, and it also implicates User Guidelines section 1 (reverse-engineering). Unofficial/modified *apps* have their own documented warning-email enforcement (section 3).
- **Premium assumption:** Web API playback control and Developer Policy section IV.1 streaming both effectively require Premium. On Free, do not attempt to work around ads, shuffle-only or skip limits.

#### 4.6 Start times and human context
- Sample start times from the *user's own* historical listening distribution (e.g. their exported streaming history / recently-played hours) with wide jitter, rather than a fixed 23:00 start or a uniform-random 24-hour scatter (a 03:40 start for a user who never listens at night is its own anomaly). Never start at exactly the same minute on consecutive days.
- Yield to reality: if the user is actively listening, travelling (IP country changes), or the device is in use, defer. If Spotify shows any warning, CAPTCHA, greyed-out tracks or playback restriction, stop - do not retry-loop.

### 5. Does Wrapped count all listening? Filters that decide whether Spotifylarped works at all

From Spotify's official "How Wrapped is calculated", https://support.spotify.com/us/article/spotify-wrapped-calculation/ (verified live, 2026 edition):

- **Window:** "The 2026 Wrapped personalized experience covers what you listened to from **January 1 to November 15, 2026**." Listening after mid-November does not count for that year's Wrapped at all. Any yearly-target pacing must use ~319 days, not 365.
- **Minimum duration:** "A song counts once you've played it for **more than 30 seconds**. Podcasts and audiobooks count after 60 seconds." Sub-30-second plays count for nothing in Wrapped (neither top lists nor minutes: "Your total minutes add up the time from every play that counts toward Wrapped (songs played for at least 30 seconds…)").
- **Offline: counts fully.** Table: Offline listening - Top lists **Yes**, Total minutes **Yes**.
- **Private sessions: the critical exclusion.** Private sessions - Top lists **No**, Total minutes **Yes**. Same for playlists/tracks **excluded from your taste profile** and for listening with the **kids and family toggle turned off**, and for **background sounds like white noise** (minutes only). So Spotifylarped must run with Private Session **off** and taste-profile exclusion **off** for its picks, or it will inflate minutes while producing *no* top artists/songs - the opposite of the user's goal. Conversely, users should be told to use Private Session for listening they *don't* want in Wrapped.
- **Rankings:** Top Songs are "ranked by the number of times you've streamed each one" (play *count*, not minutes - short favourite tracks gain rank faster per minute); Top Artists are "calculated based on your streams" (primary artist weighted more than secondary on multi-artist tracks); Top Albums use "an album score, which measures how often and evenly you streamed an album. You need to have listened to at least 70% of tracks or 15 tracks for an album to qualify. … Singles, EPs, and compilations are not considered albums."
- **Shared listening counts:** "If someone else uses your account, or a shared speaker or device, their listening counts toward your Wrapped too."
- **No retroactive fixing:** "You can't change your Wrapped once it's released."
- Eligibility thresholds for a personalised Wrapped (≥30 songs >30 s, ≥5 artists) are reported in secondary coverage of Spotify's Newsroom methodology (e.g. https://www.anygen.io/showcase/is-spotify-wrapped-accurate/index.html ) - a pick pool narrower than that risks a thin Wrapped regardless of minutes.

**Does Wrapped count *all* (non-private, >30 s, in-window) listening?** Spotify presents Wrapped as based on what you listened to, with the exclusions above, and notes third-party stats apps "might count your listening differently." Spotify does **not** publicly promise that streams it has classified as artificial are included in Wrapped, and its Artists-side policy is to remove confirmed artificial streams from public numbers and to give them "no benefit." Whether and how that cleaning feeds the *listener's own* Wrapped is **not documented in any source found** - flag this as the central open question: the app cannot promise that automated plays will survive into Wrapped even if the account is never warned.

### 6. Recommended algorithm specification

#### 6.1 First, the arithmetic the app must show the user

- Wrapped window: 319 days (1 Jan-15 Nov 2026).
- 100,000 minutes ÷ 319 days = **313 minutes/day, every day, with no silent days** - 5.2 hours/day. Against Spotify's own 1-2 h/day average, that is roughly **3-5× a typical listener, sustained for 10.5 months.**
- Under the hard caps in section 6.2 (automated ≤240 min on a day, ~5 active days/week ≈ 228 active days in the window), the maximum automated contribution is ≈ **54,000-55,000 minutes**. The rest of a 100,000 total would have to come from the user's genuine listening (≈140+ min/day of real listening, every day). **If the user's genuine listening is not already at that level, the app must declare the 100,000 target infeasible under its own safety caps and offer a lower target - it must never "catch up" by raising caps.** Catch-up surges are also the spike pattern Spotify tells artists to watch for.

#### 6.2 Hard safety limits (non-configurable; exceeding them disables scheduling)

| Parameter | Spec |
|---|---|
| Automated minutes / day | Target range **60-180 min**; absolute hard cap **240 min/day** (all sessions combined) |
| Automated minutes / week | Hard cap **1,100 min/week** |
| Sessions / day | **1-3** sessions; session length sampled **35-95 min** (median ~60); night session, if enabled, **one only, 45-120 min, auto-stop (sleep-timer behaviour), never past +120 min** |
| Breaks | Between sessions **≥90 min**; within a session, no artificial micro-pauses except section 6.3 pauses |
| Active days | **4-6 days/week** sampled; **≥1 full silent day/week, ≥6 silent days in any rolling 30 days**; no more than **5 consecutive active days** |
| Clock window | Sessions only inside the user's own habitual listening hours (learned from history, default **07:00-01:00 local**); start-time jitter **±50 min** around a sampled habitual start; never the same start minute two days running; **no 24/7 mode, no "run until target met" mode** |
| Per-track / per-artist caps | Same track: **≤3 plays/day, ≤12 plays/week**; no repeat within **10 tracks or 45 min**; any single artist **≤40% of a day's automated minutes** (unless the pool contains only that artist, in which case daily cap drops to 120 min); any single track **≤5% of weekly automated plays** |
| Target pacing | Monthly budget = remaining target ÷ remaining days in window, with **±15% monthly jitter**; daily budget = monthly ÷ active days; **if behind pace, do not increase** - roll the shortfall forward or declare infeasible (section 6.1); stop all automated play **after 15 Nov** for that Wrapped year (it cannot count) |
| Volume / output | Web API / app volume **15-45%**, varied slightly per session; **never 0, never muted** (app or OS); require a real selected Connect/desktop device; abort session if device disappears |
| Account / device | **One account, one primary device, one household IP**; no VPN/proxy switching; no second accounts; Premium required for API control |

#### 6.3 Rotation and in-session behaviour

- **Pool construction:** user's picks expanded to full albums/discographies where they chose an artist (needed for the Wrapped album rule, section 5); require a minimum viable pool - warn if **<30 distinct tracks or <5 artists** (Wrapped eligibility / diversity, section 5).
- **Selection:** weighted shuffle-without-replacement in "bags" (each bag = a permutation of a pool subset; reshuffle only when the bag empties). Weight for track *i*: `w_i = (user_rank_weight_i)^0.7 × recency_penalty`, where `recency_penalty` decays plays in the last 7 days, so favourites are favoured but flattened - exponent 0.7 deliberately compresses a 10:1 user preference to ~5:1 in play share.
- **Album blocks:** with probability ~0.15 per session, replace the bag segment with a coherent album block (≥70% of that album's tracks, in album order, no repeats) - this is how real album listening looks and how Wrapped albums qualify.
- **Genuine-mix share:** **20-30% of each session** drawn from the user's own liked songs / recently genuinely played tracks outside the target pool; user's live listening always pre-empts and counts toward the daily budget first.
- **Completion profile (bounded, not per-track scripted):** ~**88-94%** of tracks play to completion; ~**4-8%** are skipped after 40-80% progress; ~**2-4%** are skipped before 30 s (these earn no Wrapped credit - that waste is intentional and must be disclosed); ~**5%** of tracks get one mid-track pause of 15-90 s; repeat-one is **disabled**; shuffle stays **on** except during album blocks. Do not implement seeks, volume fiddling or like/save/follow actions as "humanisation."
- **Failure handling:** on any API error pattern suggesting restriction, greyed tracks, CAPTCHA, login challenge or Spotify warning email the user reports: **halt all automation for ≥30 days**, surface the warning verbatim, and require explicit user acknowledgement to resume at 50% caps. Never auto-retry around a restriction, never rotate accounts/devices/IPs to evade one (circumventing enforcement is itself banned - User Guidelines preamble).

#### 6.4 Client architecture

- Scheduler (local, open-source) -> **official Spotify Web API** (`user-modify-playback-state`, `user-read-playback-state` scopes only) -> **official Spotify app / Connect device plays the audio**. The scheduler never streams, downloads, records or proxies audio; it only starts/pauses/skips/transfers and sets shuffle/volume on the user's own active device, displaying cover art/metadata if it shows any content (Developer Policy section II.5).
- No librespot, no modified clients, no headless browsers driving the Web Player, no credential sharing (user signs in via Spotify OAuth themselves; app never sees a password).
- Local-only logs (track, start, duration, completion, device) so the user can audit pace vs caps and export evidence of their pattern if Spotify ever queries the account; logs never leave the machine.
- Rename the app per section 1.3 (no "Spot"/"Spotify" in the name, no implied endorsement).

#### 6.5 Warnings the app must show, honestly, before first run

1. "This app automates playback. Spotify's User Guidelines section 8 and Developer Policy section II.2 prohibit artificially increasing play counts 'using any bot, script or other automated process… or any other means.' **This app is therefore against Spotify's written rules as described, even though the music really plays, on your own account, for no money.**"
2. "Possible consequences include: your plays being removed/filtered so they do not affect Wrapped, charts or counts; royalties for those plays being withheld from the artists you chose; those artists' tracks being flagged, playlist-removed or charged for through their distributor; and your account being warned, restricted or disabled, and your subscription cancelled - this has happened to a listener for overnight looping (2013 case linked)."
3. "No setting makes this safe or undetectable. Spotify does not publish its detection thresholds, says fan loop/volume/detection-avoidance tactics are 'broadly captured' by its systems, and can change Wrapped's methodology or its enforcement at any time, including after 15 November when it is too late to change your Wrapped."
4. "A 100,000-minute target cannot be reached by this app under its safety caps alone (max ≈55,000 automated minutes in the Wrapped window). Any app that promises 100,000 automated minutes is promising ~5+ hours a day, every day - the pattern most likely to be flagged."
5. "Muted/silent playback is not supported: counting of muted plays is disputed, and Spotify names volume tricks as a penalty tactic. If you cannot have sound on, do not run a session."
6. "Use at your own risk, on an account you can afford to lose, with artists you are willing to risk harming. The genuinely safe way to change your Wrapped is to actually listen more, in Private Session off, before 15 November."

A defensible "joke app" framing is to ship the scheduler with these caps and warnings as the joke's punchline - the app that talks you out of itself - rather than marketing evasion.

---

## Could not verify

- **Whether artificial-stream cleaning feeds into a listener's own Wrapped.** Spotify documents cleaning of public artist metrics/charts/royalties, and Wrapped's inclusion/exclusion table, but no source found connects the two for personal Wrapped. This is the mission's largest open question.
- **Any exact detection thresholds** (daily hours, volume %, session length, skip rate). Spotify deliberately does not publish them; the "18 h/day, >10% volume, 6-month account age" figures circulating in Community posts are a user's *proposal*, not Spotify policy.
- **Muted / zero-volume counting.** Sources directly conflict (section 4.4); Spotify's only on-record moderator statement says a muted-browser play ≥30 s "should count," while several secondary sources say muted plays do not count.
- **Recent listener bans for self-looping.** No independently verified 2024-2026 case was found; the on-point disable is from 2013 and the reassuring answer is from a non-employee Community contributor in 2023. No Spotify-published listener-enforcement statistics exist in the sources found.
- **Average-listening figures** vary by source (Spotify Ads: 1-2 h/day; IFPI all-format: ~177 min/day; various aggregators: ~148 min/day / ~25 h/month). The report uses Spotify Ads as the Spotify-specific anchor and treats the others as context only.

## Sources

Primary - verified live 2026-12-07:
- Spotify User Guidelines - https://www.spotify.com/sz/legal/user-guidelines/
- Spotify Developer Policy (effective 15 May 2025) - https://developer.spotify.com/policy
- Spotify Terms and Conditions of Use (updated 10 Nov 2026) - https://www.spotify.com/mt/legal/end-user-agreement/
- Spotify Platform Rules - https://www.spotify.com/platform-rules/plain/
- Artificial Streaming - Spotify for Artists - https://artists.spotify.com/artificial-streaming
- How Wrapped is calculated - Spotify Support - https://support.spotify.com/us/article/spotify-wrapped-calculation/
- Community: Account disabled (2013, "unusually high streaming activity") - https://community.spotify.com/t5/Accounts/Account-disabled/m-p/387350/highlight/true
- Community: Can I be banned for listening a song repeatedly? (2023) - https://community.spotify.com/forum/en/discussion/comment/5517993
- Community: If browser is muted, does the stream count (moderator, 2025) - https://community.spotify.com/forum/en/discussion/7123429/if-browser-is-muted-does-the-stream-counts

Secondary - index only 2026-12-07:
- Artificial streaming and paid 3rd-party services - Spotify Support - https://support.spotify.com/la/artists/article/third-party-services-that-guarantee-streams/
- MusicTech, Spotify: artists should "discourage" fans who "inorganically" stream - https://musictech.com/news/industry/spotify-artists-should-discourage-fans-who-inorganically-stream/?ref=songsbrew.com
- Spotify Ads, The Everyday Listener (average 1-2 h/day) - https://ads.spotify.com/en-CA/audiences/the-everyday-listener/
- AIM/IMPALA/WIN Streaming Fraud Working Group (fraud taxonomy incl. looping) - https://associates.aim.org.uk/hc/en-gb/categories/360003484778
- Dynamoi, Spotify Fake Streams penalty / detection patterns - https://dynamoi.com/learn/ai-music-distribution/spotify-fake-streams-penalty ; https://dynamoi.com/learn/playlist-pitching/spotify-artificial-streaming-policy
- PromoSound, How Does Spotify Detect Fake Streams? - https://promosoundgroup.net/blogs/news/how-does-spotify-detect-fake-streams-what-artists-need-to-know
- The Debut Room, Spotify Bots and Fake Streams (distributor fees/practice) - https://thedebutroom.com/promotion/spotify-bots-and-fake-streams/
- librespot disclaimer via nbpr_librespot - https://hex.pm/packages/nbpr_librespot/0.8.0/files
- TechPenny, Does Spotify Count Muted Streams? - https://techpenny.com/does-spotify-count-muted-streams-we-checked/ ; TechJunkie (contrary view) - https://www.techjunkie.com/view-downloads-plays-song-spotify/
- IBTimes India, Spotify "abnormal activity" unauthorised-app warnings (2018) - https://www.ibtimes.co.in/how-unblock-spotify-account-after-receiving-abnormal-activity-email-762860
- Michael Smith DOJ case summary - https://whosung.com/guides/michael-smith-ai-streaming-fraud-case/
- Community idea proposing (not stating) Wrapped anti-cheat thresholds - http://community.spotify.com/forum/en/discussion/7564800/spotify-wrapped-top-5-listeners-artist-dinner-invite-double-opt-in
