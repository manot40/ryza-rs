//! Domain state stores and their atomic JSON persistence ([`storage`]):
//! pure logic (no NSH, globals, or clock reads), so `cargo test` exercises
//! the rules exactly as the app runs them.

pub mod alarm;
pub mod config;
pub mod game;
pub mod longmem;
pub mod memory;
pub mod misc;
pub mod quests;
pub mod session;
pub mod stage_nav;
pub mod storage;
pub mod world;

pub use alarm::{AlarmItem, AlarmState, AlarmTod};
pub use config::Settings;
pub use game::GameState;
pub use longmem::LongMemState;
pub use memory::MemoryState;
pub use misc::{DailyState, NsfwState, OnboardingState, WelcomeState};
pub use quests::QuestState;
pub use session::SessionState;
pub use world::WorldData;
