use super::*;
use crate::state::misc::WELCOME_GROUPS;
use crate::state::quests::{CHAIN, DynamicQuest, SAIL_COST};

/// Two areas: `area_01` (home island) and `area_02` (needs the ship).
fn world() -> WorldData {
    WorldData::from_json(
        r#"{"areas":[
            {"id":"area_01","name":"クーケン島","fields":[
                {"id":"field_01_001","name":"F1","stages":[
                    {"id":"stage_01_001_04","name":"ライザの家"},
                    {"id":"stage_01_001_05","name":"港"}]}]},
            {"id":"area_02","name":"王都","fields":[
                {"id":"field_02_001","name":"F2","stages":[
                    {"id":"stage_02_001_01","name":"広場"}]}]}]}"#,
        r#"{"npcs":[{"id":"npc_tao","name":"Tao","resolveOrder":1,
            "bases":[{"stageId":"stage_01_001_05","pct":100}]}]}"#,
    )
    .expect("world json")
}

fn same(text: &str) -> String {
    text.to_owned()
}

fn stores() -> SaveSnapshot {
    let mut stores = SaveSnapshot::default();
    stores.settings.state.stage = HOME_STAGE.to_owned();
    stores.game.stamina = 10;
    stores
}

#[test]
fn civil_dates_round_trip_known_days() {
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(20_804), (2026, 12, 17));
    assert_eq!(daily_key(20_804), "2026-12-17");
    assert_eq!(iso_date(19_783), "2024-03-01", "leap-year boundary");
    assert_eq!(civil_from_days(-1), (1969, 12, 31));
}

#[test]
fn local_day_applies_the_js_timezone_offset() {
    // 2026-12-17T23:30Z is already the 18th in UTC+7 (offset -420).
    let at = 20_804 * DAY_MS + 23 * 3_600_000 + 30 * 60_000;
    assert_eq!(local_day(at, 0), 20_804);
    assert_eq!(local_day(at, -420), 20_805);
    assert_eq!(local_day(at, 300), 20_804);
}

#[test]
fn travel_moves_free_meets_guests_and_advances_explore() {
    let world = world();
    let mut stores = stores();
    stores.quests.chain_no = 2; // explore, need 2
    let result = travel(&mut stores, Some(&world), "stage_01_001_05", 7, &same).expect("travel");
    assert_eq!(stores.settings.state.stage, "stage_01_001_05");
    assert_eq!(stores.game.stamina, 10, "map travel is free");
    assert_eq!(TRAVEL_COST, 0);
    assert_eq!(result.met, vec!["Tao".to_owned()], "today's guest is met");
    assert!(stores.game.met_charas.contains(&"npc_tao".to_owned()));
    assert_eq!(stores.quests.step, 1, "explore progressed");
    assert!(!result.quest_ready);
    assert_eq!(stores.welcome.milestones.get("map"), Some(&true));
    assert_eq!(result.stage_name, "港");
}

#[test]
fn travel_is_free_even_at_zero_stamina() {
    let world = world();
    let mut stores = stores();
    stores.settings.app.cheat = false;
    stores.game.stamina = 0;
    let res = travel(&mut stores, Some(&world), "stage_01_001_05", 1000, &same)
        .expect("free travel succeeds at 0 stamina");
    assert_eq!(res.stage_id, "stage_01_001_05");
    assert_eq!(stores.game.stamina, 0);
    assert_eq!(world_map(Some(&world), &stores, &same).travel_cost, 0);
}

#[test]
fn travel_is_free_under_cheat() {
    let world = world();
    let mut stores = stores();
    stores.settings.app.cheat = true;
    stores.game.stamina = 0;
    travel(&mut stores, Some(&world), "stage_01_001_05", 1, &same).expect("cheat travel");
    assert_eq!(stores.game.stamina, 0);
}

#[test]
fn travel_refuses_locked_areas_until_sailing() {
    let world = world();
    let mut stores = stores();
    let before = stores.clone();
    assert_eq!(
        travel(&mut stores, Some(&world), "stage_02_001_01", 1, &same),
        Err(RpgError::Locked)
    );
    assert_eq!(stores, before, "a refused trip changes nothing");
    stores.game.sailed = true;
    travel(&mut stores, Some(&world), "stage_02_001_01", 1, &same).expect("after sailing");
    assert_eq!(stores.settings.state.stage, "stage_02_001_01");
}

#[test]
fn travel_refuses_unknown_and_same_stage_trips() {
    let world = world();
    let mut stores = stores();
    assert_eq!(
        travel(&mut stores, Some(&world), "stage_99", 1, &same),
        Err(RpgError::UnknownStage)
    );
    assert_eq!(
        travel(&mut stores, Some(&world), HOME_STAGE, 1, &same),
        Err(RpgError::SameStage)
    );
    assert_eq!(stores.settings.state.stage, HOME_STAGE);
}

#[test]
fn travel_without_a_world_index_accepts_any_stage() {
    let mut stores = stores();
    let result = travel(&mut stores, None, "stage_01_002_01", 1, &same).expect("asset-free");
    assert_eq!(result.stage_name, "stage_01_002_01");
}

#[test]
fn sleep_home_refills_advances_the_day_and_notes_memory() {
    let mut stores = stores();
    stores.settings.state.stage = "stage_01_001_05".to_owned();
    stores.settings.state.tod = "ngt".to_owned();
    stores.settings.state.day = 3;
    stores.game.stamina = 0;
    stores.settings.memory.enabled = true;
    let result = sleep_home(&mut stores, 99);
    assert_eq!(stores.settings.state.stage, HOME_STAGE);
    assert_eq!(stores.settings.state.tod, "mor");
    assert_eq!(result.day, 4);
    assert_eq!(stores.game.stamina, stores.game.max_stamina());
    assert_eq!(stores.memory.sessions.len(), 1, "memory note written");
    assert!(!stores.settings.tick_clock(22, 99), "morning holds");

    stores.settings.memory.enabled = false;
    sleep_home(&mut stores, 100);
    assert_eq!(stores.memory.sessions.len(), 1, "no note with memory off");
}

#[test]
fn world_map_marks_locks_current_stage_and_guests() {
    let world = world();
    let stores = stores();
    let map = world_map(Some(&world), &stores, &same);
    assert!(map.available);
    assert_eq!(map.areas.len(), 2);
    assert!(!map.areas[0].locked && map.areas[0].current);
    assert!(map.areas[1].locked, "area_02 needs the ship");
    let home = &map.areas[0].fields[0].stages[0];
    assert!(home.current);
    let harbor = &map.areas[0].fields[0].stages[1];
    assert_eq!(harbor.guests.len(), 1);
    assert!(!harbor.guests[0].met);
    assert_eq!(map.travel_cost, TRAVEL_COST);
}

#[test]
fn cheat_mode_unlocks_areas_on_the_map_without_sailing() {
    let world = world();
    let mut stores = stores();
    stores.settings.app.cheat = true;
    let map = world_map(Some(&world), &stores, &same);
    assert!(!map.sailed, "cheat does not fake the voyage");
    assert!(!map.areas[1].locked, "area_02 is open under cheat");
    assert_eq!(map.travel_cost, 0);
}

#[test]
fn cheat_mode_bypasses_the_sailing_gate_when_travelling() {
    let world = world();
    let mut stores = stores();
    stores.settings.app.cheat = true;
    travel(&mut stores, Some(&world), "stage_02_001_01", 1, &same).expect("cheat trip");
    assert_eq!(stores.settings.state.stage, "stage_02_001_01");
    assert!(!stores.game.sailed, "the voyage flag is untouched");
}

#[test]
fn claiming_quest_8_without_the_fare_reports_no_money_and_changes_nothing() {
    let mut stores = stores();
    stores.quests.chain_no = 8;
    stores.game.money = SAIL_COST - 1;
    let before = stores.clone();
    assert_eq!(claim_main(&mut stores, 1, &same), Err(RpgError::NoMoney));
    assert_eq!(stores, before);
}

#[test]
fn world_map_is_empty_without_assets() {
    let map = world_map(None, &stores(), &same);
    assert!(!map.available);
    assert_eq!(map.areas.len(), 0);
}

#[test]
fn claim_main_requires_the_goal_then_pays_and_advances() {
    let mut stores = stores();
    assert_eq!(claim_main(&mut stores, 1, &same), Err(RpgError::NotReady));
    stores.quests.step = CHAIN[0].need;
    let money = stores.game.money;
    let claim = claim_main(&mut stores, 1, &same).expect("claim");
    assert_eq!(claim.exp, reward_for(1).exp);
    assert_eq!(stores.game.money, money + i64::from(reward_for(1).money));
    assert_eq!(stores.quests.chain_no, 2);
    assert_eq!(stores.welcome.milestones.get("quest"), Some(&true));
    assert_eq!(stores.game.welcome_activity.get("mission_clear"), Some(&1));
    assert!(!claim.sailed);
}

#[test]
fn claiming_quest_8_pays_the_fare_and_sets_sail() {
    let mut stores = stores();
    stores.quests.chain_no = 8;
    stores.game.money = 150;
    assert_eq!(
        claim_main(&mut stores, 1, &same),
        Err(RpgError::NoMoney),
        "the fare is 200 G"
    );
    stores.game.money = 250;
    let claim = claim_main(&mut stores, 1, &same).expect("sail");
    assert!(claim.sailed);
    assert!(stores.game.sailed);
    assert_eq!(
        stores.game.money,
        250 - SAIL_COST + i64::from(reward_for(8).money)
    );
    assert_eq!(stores.quests.chain_no, 9);
}

#[test]
fn finishing_the_chain_leaves_the_side_slot_empty() {
    let mut stores = stores();
    stores.quests.chain_no = 24;
    stores.quests.step = CHAIN[23].need;
    claim_main(&mut stores, 1, &same).expect("last quest");
    assert!(stores.quests.chain_complete());
    assert_eq!(stores.quests.side, None);
    assert_eq!(claim_main(&mut stores, 1, &same), Err(RpgError::NoQuest));
}

#[test]
fn house_quest_costs_gold_and_cheat_waives_it() {
    let mut stores = stores();
    stores.quests.chain_no = 20;
    stores.game.money = 499;
    assert_eq!(claim_main(&mut stores, 1, &same), Err(RpgError::NoMoney));
    let reward = i64::from(reward_for(20).money);
    let mut cheat = stores.clone();
    cheat.settings.app.cheat = true;
    claim_main(&mut cheat, 1, &same).expect("cheat claim");
    assert_eq!(cheat.game.money, 499 + reward);
    stores.game.money = 500;
    claim_main(&mut stores, 1, &same).expect("paid claim");
    assert_eq!(stores.game.money, reward);
    assert!(stores.quests.milestones.quest20_paid);
}

#[test]
fn dynamic_side_quest_shows_its_obstacle_and_claims() {
    let mut stores = stores();
    stores.quests.dynamic_side = Some(DynamicQuest {
        title: "Moonlight Dew".to_owned(),
        obstacle: "Fog blocks the cliff path".to_owned(),
        ..DynamicQuest::default()
    });
    let side = quest_board(&stores, &same).side.expect("side quest");
    assert_eq!(side.obstacle, "Fog blocks the cliff path");
    assert_eq!(
        claim_side(&mut stores, 2, 1, &same),
        Err(RpgError::NotReady)
    );
    stores.quests.dynamic_side.as_mut().expect("quest").complete = true;
    let claim = claim_side(&mut stores, 2, 1, &same).expect("claimed");
    assert_eq!(claim.title, "Moonlight Dew");
    assert_eq!(stores.quests.dynamic_side, None);
}

#[test]
fn side_quests_claim_reroll_and_never_repeat_back_to_back() {
    let mut stores = stores();
    assert_eq!(claim_side(&mut stores, 0, 1, &same), Err(RpgError::NoQuest));
    let index = reroll_side(&mut stores, 2);
    assert_eq!(stores.quests.side, Some((index, 0)));
    assert_eq!(
        claim_side(&mut stores, 0, 1, &same),
        Err(RpgError::NotReady)
    );
    let need = POOL[index].need;
    stores.quests.side = Some((index, need));
    let claim =
        claim_side(&mut stores, u64::try_from(index).expect("index"), 1, &same).expect("claim");
    assert_eq!(claim.money, SIDE_REWARD.money);
    let (next, step) = stores.quests.side.expect("next side quest");
    assert_ne!(next, index, "the next pool quest differs");
    assert_eq!(step, 0);
    let rerolled = reroll_side(&mut stores, u64::try_from(next).expect("index"));
    assert_ne!(rerolled, next, "a reroll always changes the quest");
}

#[test]
fn quest_board_reports_main_side_and_readiness() {
    let mut stores = stores();
    stores.quests.side = Some((0, POOL[0].need));
    let board = quest_board(&stores, &same);
    let main = board.main.expect("main quest");
    assert_eq!(main.no, 1);
    assert!(!main.ready);
    let side = board.side.expect("side quest");
    assert!(side.ready);
    assert_eq!(side.kind, "side");
    stores.quests.chain_no = 25;
    assert!(quest_board(&stores, &same).chain_complete);
}

#[test]
fn daily_claim_pays_the_streak_day_once_per_local_day() {
    let mut stores = stores();
    stores.game.stamina = 1;
    let claim = claim_daily(&mut stores, 100, 1, &same).expect("day 1");
    assert_eq!(claim.day, 1);
    assert!(claim.refilled, "day 1 refills stamina");
    assert_eq!(stores.game.stamina, stores.game.max_stamina());
    assert_eq!(
        claim_daily(&mut stores, 100, 2, &same),
        Err(RpgError::AlreadyClaimed)
    );
    let money = stores.game.money;
    let claim = claim_daily(&mut stores, 101, 3, &same).expect("day 2");
    assert_eq!(claim.money, 120);
    assert_eq!(stores.game.money, money + 120);
    assert_eq!(stores.daily.streak, 2);
    assert_eq!(stores.game.welcome_activity.get("login_bonus"), Some(&2));
    assert_eq!(stores.welcome.day, 2, "welcome days follow logins");
}

#[test]
fn daily_claim_after_a_gap_restarts_the_streak() {
    let mut stores = stores();
    claim_daily(&mut stores, 100, 1, &same).expect("day 1");
    claim_daily(&mut stores, 101, 1, &same).expect("day 2");
    let claim = claim_daily(&mut stores, 105, 1, &same).expect("after a gap");
    assert_eq!(claim.day, 1, "the streak restarted");
    assert_eq!(stores.daily.streak, 1);
}

#[test]
fn daily_board_marks_claimed_today_and_availability() {
    let mut stores = stores();
    let board = daily_board(&stores.daily, 100, &same);
    assert!(board.available);
    assert!(board.days[0].today);
    assert_eq!(board.days.len(), 7);
    claim_daily(&mut stores, 100, 1, &same).expect("claim");
    let board = daily_board(&stores.daily, 100, &same);
    assert!(!board.available);
    assert!(board.days[0].claimed && board.days[0].today);
    assert_eq!(board.days[2].item_count, 3, "day 3 pays distilled water x3");
}

#[test]
fn welcome_claims_need_an_open_finished_unclaimed_group() {
    let mut stores = stores();
    let first = WELCOME_GROUPS[0];
    assert_eq!(
        claim_welcome(&mut stores, "nope", 1),
        Err(RpgError::UnknownGroup)
    );
    assert_eq!(
        claim_welcome(&mut stores, first.id, 1),
        Err(RpgError::NotReady)
    );
    for mission in first.missions {
        stores
            .game
            .welcome_activity
            .insert(mission.activity.to_owned(), mission.need);
    }
    let money = stores.game.money;
    let claim = claim_welcome(&mut stores, first.id, 1).expect("claim");
    assert_eq!(claim.money, 300);
    assert_eq!(stores.game.money, money + 300);
    assert_eq!(
        claim_welcome(&mut stores, first.id, 1),
        Err(RpgError::AlreadyClaimed)
    );
    assert_eq!(
        claim_welcome(&mut stores, WELCOME_GROUPS[1].id, 1),
        Err(RpgError::GroupLocked),
        "step 2 opens on welcome day 3"
    );
    let board = welcome_board(&stores);
    assert!(board.groups[0].claimed);
    assert!(!board.groups[1].open);
    assert_eq!(board.milestones.len(), 5);
}

#[test]
fn nsfw_toggle_needs_the_opt_in_and_postures_are_validated() {
    let mut stores = stores();
    assert_eq!(
        set_nsfw_active(&mut stores, true),
        Err(RpgError::NsfwDisabled)
    );
    stores.nsfw.set_enabled(true);
    set_nsfw_active(&mut stores, true).expect("opted in");
    assert!(stores.nsfw.active);
    set_posture(&mut stores, "posture_sitting").expect("sit");
    assert_eq!(stores.settings.state.posture, "posture_sitting");
    set_posture(&mut stores, "posture_sitting_agura").expect("agura");
    assert_eq!(stores.settings.state.posture, "posture_sitting_agura");
    assert_eq!(
        set_posture(&mut stores, "posture_flying"),
        Err(RpgError::InvalidPosture)
    );
}

#[test]
fn skin_catalog_groups_rigs_by_outfit() {
    let rows = vec![
        ("crf_skn_002_0001_01".to_owned(), true, false),
        ("crf_skn_002_0001_99".to_owned(), true, true),
        ("crf_skn_002_0003_01".to_owned(), false, false),
    ];
    let catalog = skin_catalog(&rows);
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0].id, "crf_skn_002_0001");
    assert_eq!(
        catalog[0].postures,
        vec!["posture_standing".to_owned(), "posture_sitting".to_owned()]
    );
    assert!(catalog[0].has_nsfw);
    assert!(!catalog[1].has_spine, "rig-less outfits are preview-only");
}

#[test]
fn skin_preview_resolves_the_first_listed_portrait_of_an_outfit() {
    let row = |id: &str, preview: Option<&str>| SkinRow {
        id: id.to_owned(),
        preview: preview.map(str::to_owned),
        ..SkinRow::default()
    };
    let rows = vec![
        row("crf_skn_002_0001_01", None),
        row(
            "crf_skn_002_0001_99",
            Some("assets/images/skins/crf_skn_002_0001_99.png"),
        ),
        row(
            "crf_skn_002_0002_01",
            Some("assets/images/skins/crf_skn_002_0002_01.png"),
        ),
    ];
    assert_eq!(
        skin_preview_rel(&rows, "crf_skn_002_0001").as_deref(),
        Some("images/skins/crf_skn_002_0001_99.png"),
        "rows of one outfit share a portrait; the asset prefix is stripped"
    );
    assert_eq!(
        skin_preview_rel(&rows, "crf_skn_002_0002").as_deref(),
        Some("images/skins/crf_skn_002_0002_01.png")
    );
    assert_eq!(skin_preview_rel(&rows, "crf_skn_002_0009"), None);
}

#[test]
fn stage_skin_follows_the_posture_when_the_rig_exists() {
    use crate::nsh_exports::stage_skin_id;
    let rigs = vec![
        "crf_skn_002_0001_01".to_owned(),
        "crf_skn_002_0001_99".to_owned(),
    ];
    assert_eq!(
        stage_skin_id("crf_skn_002_0001", "posture_sitting", &rigs),
        "crf_skn_002_0001_01"
    );
    assert_eq!(
        stage_skin_id("crf_skn_002_0001", "posture_standing", &rigs),
        "crf_skn_002_0001_99"
    );
    assert_eq!(
        stage_skin_id("my_crf", "posture_sitting", &rigs),
        "my_crf",
        "imported outfits keep their id"
    );
    assert_eq!(
        stage_skin_id("crf_skn_002_0001", "posture_sitting", &[]),
        "crf_skn_002_0001"
    );
}

#[test]
fn mode_and_style_accept_only_known_ids() {
    let mut stores = stores();
    set_mode(&mut stores, "story").expect("story is a mode");
    assert_eq!(stores.settings.state.mode, "story");
    assert_eq!(
        set_mode(&mut stores, "battle"),
        Err(RpgError::InvalidMode),
        "unknown modes are refused"
    );
    assert_eq!(
        stores.settings.state.mode, "story",
        "refusal keeps the mode"
    );
    set_style(&mut stores, "text").expect("text is a style");
    assert_eq!(stores.settings.state.style, "text");
    assert_eq!(set_style(&mut stores, "sign"), Err(RpgError::InvalidStyle));
}

#[test]
fn completing_onboarding_saves_the_profile_and_marks_it_done() {
    let mut stores = stores();
    let input = OnboardingInput {
        name: "  Kevin ".to_owned(),
        call_me: " Kev ".to_owned(),
        interests: " baking, fishing ".to_owned(),
    };
    complete_onboarding(&mut stores, &input).expect("complete");
    assert_eq!(stores.settings.profile.name, "Kevin");
    assert_eq!(stores.settings.chara.call_me, "Kev");
    assert_eq!(stores.settings.profile.interest, "baking, fishing");
    assert!(stores.settings.state.onboarding_done);
    assert!(stores.onboarding.done, "the onboarding store finishes too");
}

#[test]
fn onboarding_call_me_falls_back_to_the_name_and_the_name_is_required() {
    let mut stores = stores();
    let blank = OnboardingInput {
        name: "   ".to_owned(),
        ..OnboardingInput::default()
    };
    assert_eq!(
        complete_onboarding(&mut stores, &blank),
        Err(RpgError::EmptyName)
    );
    assert!(
        !stores.settings.state.onboarding_done,
        "refusal saves nothing"
    );

    let named = OnboardingInput {
        name: "Kevin".to_owned(),
        ..OnboardingInput::default()
    };
    complete_onboarding(&mut stores, &named).expect("complete");
    assert_eq!(stores.settings.chara.call_me, "Kevin");
}

#[test]
fn skipping_onboarding_finishes_without_touching_the_profile() {
    let mut stores = stores();
    let name_before = stores.settings.profile.name.clone();
    skip_onboarding(&mut stores);
    assert!(stores.settings.state.onboarding_done);
    assert!(stores.onboarding.done);
    assert_eq!(stores.settings.profile.name, name_before);
}

#[test]
fn world_map_attaches_calibrated_and_fallback_coordinates() {
    let world = WorldData::from_json(
        r#"{"areas":[
            {"id":"area_01","name":"A1","fields":[
                {"id":"field_01_001","name":"F1","stages":[
                    {"id":"stage_01_001_04","name":"Home"},
                    {"id":"stage_01_001_99","name":"Unknown"}]}]},
            {"id":"area_05","name":"A5","fields":[
                {"id":"field_05_012","name":"Uncalibrated","stages":[
                    {"id":"stage_05_012_01","name":"S1"}]}]}]}"#,
        r#"{"npcs":[]}"#,
    )
    .expect("world json");
    let map = world_map(Some(&world), &stores(), &same);
    let f1 = &map.areas[0].fields[0];
    assert!((f1.map_x - 0.73).abs() < 1e-6);
    assert!((f1.map_y - 0.9).abs() < 1e-6);
    assert!((f1.focus_zoom - 2.35).abs() < 1e-6);
    let s_home = &f1.stages[0];
    assert!((s_home.offset_x - (-0.84)).abs() < 1e-6);
    assert!((s_home.offset_y - (-0.25)).abs() < 1e-6);
    let s_unknown = &f1.stages[1];
    assert!(
        s_unknown.offset_x.is_finite()
            && s_unknown.offset_y.is_finite()
            && (s_unknown.offset_x != 0.0 || s_unknown.offset_y != 0.0)
    );
    let f_uncal = &map.areas[1].fields[0];
    assert!((0.15..=0.85).contains(&f_uncal.map_x));
    assert!((0.15..=0.85).contains(&f_uncal.map_y));
    assert!((f_uncal.focus_zoom - 2.15).abs() < 1e-6);
    // Deterministic across calls
    let map2 = world_map(Some(&world), &stores(), &same);
    assert_eq!(map2.areas[1].fields[0].map_x, f_uncal.map_x);
    assert_eq!(map2.areas[1].fields[0].map_y, f_uncal.map_y);
}

#[test]
fn world_map_populates_deduplicated_area_and_field_guests() {
    let world = WorldData::from_json(
        r#"{"areas":[
            {"id":"area_01","name":"A1","fields":[
                {"id":"field_01_001","name":"F1","stages":[
                    {"id":"stage_01_001_04","name":"Home"},
                    {"id":"stage_01_001_05","name":"Harbor"}]},
                {"id":"field_01_002","name":"F2","stages":[
                    {"id":"stage_01_002_01","name":"Square"}]}]}]}"#,
        r#"{"npcs":[
            {"id":"npc_tao","name":"Tao","resolveOrder":1,"bases":[{"stageId":"stage_01_001_05","pct":100}]},
            {"id":"npc_lent","name":"Lent","resolveOrder":2,"bases":[{"stageId":"stage_01_001_04","pct":100}]}]}"#,
    )
    .expect("world json");
    let map = world_map(Some(&world), &stores(), &same);
    let area_guests: Vec<&str> = map.areas[0]
        .guests
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    assert_eq!(area_guests, vec!["Lent", "Tao"]);
    let f1_guests: Vec<&str> = map.areas[0].fields[0]
        .guests
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    assert_eq!(f1_guests, vec!["Lent", "Tao"]);
    assert!(map.areas[0].fields[1].guests.is_empty());
}

#[test]
fn chara_icon_path_maps_aliases_and_strips_prefix() {
    assert_eq!(
        chara_icon_rel("npc_ryza").as_deref(),
        Some("images/chara_icons/ryza.png")
    );
    assert_eq!(
        chara_icon_rel("ryza").as_deref(),
        Some("images/chara_icons/ryza.png")
    );
    assert_eq!(
        chara_icon_rel("npc_empel").as_deref(),
        Some("images/chara_icons/ampel.png")
    );
    assert_eq!(
        chara_icon_rel("npc_klaudia").as_deref(),
        Some("images/chara_icons/claudia.png")
    );
    assert_eq!(
        chara_icon_rel("npc_patricia").as_deref(),
        Some("images/chara_icons/patrizia.png")
    );
    assert_eq!(chara_icon_rel(""), None);
    assert_eq!(chara_icon_rel("../secret"), None);
    assert_eq!(chara_icon_rel("npc_a/b"), None);
    assert_eq!(
        area_thumb_rel("area_01").as_deref(),
        Some("world_map/area_thumbs/area_01.jpg")
    );
    assert_eq!(
        area_thumb_rel("area_05").as_deref(),
        Some("world_map/areas/area_05.jpg")
    );
    assert_eq!(area_thumb_rel("../evil"), None);
}

/// [`world`] whose Tao always leaves for one of the other two stages.
fn roaming_world() -> WorldData {
    WorldData::from_json(
        r#"{"areas":[{"id":"area_01","name":"A","fields":[
            {"id":"field_01_001","name":"F1","stages":[
                {"id":"stage_01_001_04","name":"home"},
                {"id":"stage_01_001_05","name":"harbor"},
                {"id":"stage_01_001_06","name":"farm"}]}]}]}"#,
        r#"{"npcs":[{"id":"npc_tao","name":"Tao","resolveOrder":1,
            "bases":[{"stageId":"stage_01_001_05","pct":100}],
            "move":{"area":0,"field":0,"stage":100}}]}"#,
    )
    .expect("world json")
}

/// A `(day, away, here)` where Tao is at home in band `here` but not `away`.
fn band_that_brings_tao_home(world: &WorldData) -> (u32, TimeOfDay, TimeOfDay) {
    let home = |day, tod| !world.npcs_at(HOME_STAGE, day, tod).is_empty();
    (1..50)
        .find_map(|day| {
            let here = TimeOfDay::ALL.into_iter().find(|tod| home(day, *tod))?;
            let away = TimeOfDay::ALL.into_iter().find(|tod| !home(day, *tod))?;
            Some((day, away, here))
        })
        .expect("Tao moves within some day")
}

#[test]
fn world_map_places_guests_by_normalized_time_of_day() {
    let world = roaming_world();
    let (day, away, here) = band_that_brings_tao_home(&world);
    let mut stores = stores();
    stores.settings.state.day = day;
    let areas = |stores: &mut SaveSnapshot, tod: &str| {
        tod.clone_into(&mut stores.settings.state.tod);
        world_map(Some(&world), stores, &same).areas
    };
    let at_home = areas(&mut stores, here.code());
    assert_ne!(at_home, areas(&mut stores, away.code()), "bands differ");
    assert_eq!(
        at_home,
        areas(&mut stores, &format!(" {} ", here.code().to_uppercase())),
        "spelling does not matter"
    );
}

#[test]
fn guests_arriving_with_a_new_time_band_are_met() {
    let world = roaming_world();
    let (day, away, here) = band_that_brings_tao_home(&world);
    let mut stores = stores();
    stores.settings.state.day = day;
    stores.settings.state.set_time_of_day(away, 1);
    meet_guests(&stores.settings, &mut stores.game, Some(&world), 1);
    assert!(stores.game.met_charas.is_empty(), "nobody is home yet");

    stores.settings.state.set_time_of_day(here, 2);
    let met = meet_guests(&stores.settings, &mut stores.game, Some(&world), 2);
    assert_eq!(met, vec!["Tao".to_owned()]);
    assert_eq!(stores.game.met_charas, vec!["npc_tao".to_owned()]);
}
