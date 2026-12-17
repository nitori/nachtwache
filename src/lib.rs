//! nachtwache: a crawler that watches websites for problems and serves the
//! results through a JSON API. The design is described in `docs/`.

pub mod api;
pub mod app;
pub mod checks;
pub mod config;
pub mod crawl;
pub mod db;
pub mod dns;
pub mod html;
pub mod issues;
pub mod origin;
pub mod page;
pub mod report;
pub mod site;
pub mod size;
pub mod time;
