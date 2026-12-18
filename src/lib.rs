//! `bff-mairie360`, the single Backend-for-Frontend of the Mairie360 business front (actix-web).

pub mod app;
pub mod body;
pub mod features;
pub mod openapi;
pub mod realtime;
pub mod routes;
pub mod startup;

pub use app::{app, app_with};
