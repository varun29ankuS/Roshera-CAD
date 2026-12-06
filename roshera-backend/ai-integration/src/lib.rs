//! AI integration for natural language CAD commands
//!
//! This crate provides natural language processing capabilities
//! for the Roshera CAD system.

// Reason: the workspace denies unwrap/expect/panic in PRODUCTION code (this
// attribute is inert outside `cfg(test)`). In unit tests, panicking is the
// test framework's failure mechanism. Enforced since CI clippy exit-code
// hardening (tasks #43/#53).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod audio_processor;
pub mod audio_processor_advanced;
pub mod audio_processor_simple;
pub mod commands;
pub mod context_builder;
pub mod parser;
pub mod providers;
pub mod smart_router;
pub mod tool_dispatch;
pub mod translator;
pub mod universal_endpoint;

pub use commands::{Operation, VoiceCommand};
pub use context_builder::{ContextBuilder, RichAIContext, SceneAnalysis, UserContext};
pub use providers::{ASRProvider, LLMProvider, ProviderManager, TTSProvider};

// Vision pipeline types
pub use smart_router::{SmartRouter, SmartRouterConfig, SmartRouterError};
pub use universal_endpoint::{UniversalEndpoint, UniversalEndpointConfig};

// Re-export commonly used types from shared-types
