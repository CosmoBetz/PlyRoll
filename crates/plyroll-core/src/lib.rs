//! PlyRoll core: geometry, DXF import, ply/material model, fibre-orientation
//! rules, layout verification and export. The nesting solver lives in
//! `plyroll-nest` so this crate stays free of solver dependencies.

pub mod drawings;
pub mod export;
pub mod geom;
pub mod import;
pub mod job;
pub mod kits;
pub mod layup;
pub mod materials;
pub mod model;
pub mod orient;
pub mod pdf;
pub mod plybook;
pub mod project;
pub mod report;
pub mod edit;
pub mod rolls;
pub mod split;
pub mod step;
pub mod template;
pub mod verify;
pub mod view;
