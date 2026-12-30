pub mod catalog;
pub mod mock;
pub mod openai_compat;
mod openai_wire;
mod presets;
pub mod profiles;
pub mod sse;

pub use catalog::{Catalog, ProviderPreset, ResolvedModel};
pub use mock::{MockProvider, MockTurn};
pub use openai_compat::{OpenAiCompatProvider, build_request_body, parse_chunk_events};
pub use profiles::{CompatMode, ProviderProfile, ProviderStore, profile_from_preset};
pub use sse::{SseEvent, SseParser};
