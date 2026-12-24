//! The materials of a project.
//!
//! Every row of a ply's angle table is cut from one material, so the same
//! outline can be cut in UD and in twill. The first material is
//! `JobSettings::material`; rows without a material of their own use it, so a
//! project with one material is stored and nested exactly as before there
//! could be several. Each material is nested on its own roll and has its own
//! result; only the layup order and the plybook span them.
//!
//! Rows and layup steps name a material, so materials are only added,
//! replaced and removed here, where the names are kept in step.

use crate::job::validate_material;
use crate::layup::Step;
use crate::model::Material;
use crate::project::{NestResult, Project};
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

/// A material after the first one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtraMaterial {
    /// Copy of the library material, like `JobSettings::material`.
    pub material: Material,
    /// Id of the roll it is cut from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roll: Option<String>,
}

/// One of the project's materials.
#[derive(Clone, Copy, Debug)]
pub struct Slot<'a> {
    /// What rows call it: None for the first material, else its name.
    pub key: Option<&'a str>,
    pub material: &'a Material,
    pub roll: Option<&'a str>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

impl Project {
    /// The project's materials, the first one first. Empty when none is chosen.
    pub fn slots(&self) -> Vec<Slot<'_>> {
        let first = self.job.material.iter().map(|m| Slot { key: None, material: m, roll: self.job.roll.as_deref() });
        let more = self.job.more_materials.iter().map(|x| Slot { key: Some(&x.material.name), material: &x.material, roll: x.roll.as_deref() });
        first.chain(more).collect()
    }

    pub fn slot(&self, name: &str) -> Option<Slot<'_>> {
        self.slots().into_iter().find(|s| s.material.name == name)
    }

    /// Several materials?
    pub fn multi(&self) -> bool {
        !self.job.more_materials.is_empty()
    }

    /// The materials that have plies to cut, as rows call them, in order.
    pub fn cut_keys(&self) -> Vec<Option<String>> {
        let more = self.job.more_materials.iter().map(|x| Some(x.material.name.clone()));
        std::iter::once(None).chain(more).filter(|k| self.plies.iter().flat_map(|p| &p.variants).any(|v| v.qty > 0 && v.material == *k)).collect()
    }

    /// The name of the material a row or layup step is cut from.
    pub fn material_name<'a>(&'a self, key: &'a Option<String>) -> &'a str {
        match (key, &self.job.material) {
            (Some(k), _) => k,
            (None, Some(m)) => &m.name,
            (None, None) => "no material",
        }
    }

    /// A material name as rows store it: the first material is None.
    pub(crate) fn material_key(&self, name: Option<&str>) -> Result<Option<String>> {
        let Some(name) = name else { return Ok(None) };
        let slot = self.slot(name).ok_or_else(|| anyhow!("material '{name}' is not in this project"))?;
        Ok(slot.key.map(Into::into))
    }

    /// Material names are unique, and every row names one of them. A row on
    /// an unknown material would be left out of every nest without a word.
    pub(crate) fn check_materials(&self) -> Result<()> {
        let slots = self.slots();
        ensure!(self.job.material.is_some() || !self.multi(), "the project has no first material");
        for (i, s) in slots.iter().enumerate() {
            validate_material(s.material)?;
            ensure!(!s.roll.is_some_and(|r| r.trim().is_empty()), "a roll id must not be empty");
            ensure!(!slots[..i].iter().any(|o| same_name(&o.material.name, &s.material.name)), "material '{}' is already in this project", s.material.name);
        }
        for p in &self.plies {
            for v in &p.variants {
                if let Some(k) = &v.material
                    && !self.job.more_materials.iter().any(|x| x.material.name == *k)
                {
                    bail!("{} is cut from '{k}', which is not a material of this project", p.shape.name);
                }
            }
        }
        Ok(())
    }

    /// Adds a material; the first one added becomes the one rows use by default.
    pub fn add_material(&mut self, material: Material) -> Result<()> {
        self.with_materials(|p| {
            if p.job.material.is_none() {
                p.job.material = Some(material);
            } else {
                p.job.more_materials.push(ExtraMaterial { material, roll: None });
            }
            Ok(())
        })
    }

    /// Puts `material` in place of the one called `name` (None: the first, or
    /// none yet). Its plies and their place in the layup go along. A roll of
    /// another material is dropped.
    pub fn replace_material(&mut self, name: Option<&str>, material: Material) -> Result<()> {
        let key = self.material_key(name)?;
        self.with_materials(|p| {
            let new = material.name.clone();
            match &key {
                None => {
                    if p.job.material.as_ref().is_some_and(|m| m.name != new) {
                        p.job.roll = None;
                    }
                    p.job.material = Some(material);
                }
                Some(k) => {
                    let x = p.job.more_materials.iter_mut().find(|x| x.material.name == *k).expect("material_key found it");
                    if *k != new {
                        x.roll = None;
                    }
                    x.material = material;
                    p.retag(k, Some(&new));
                }
            }
            Ok(())
        })
    }

    /// Removes a material no ply is cut from. After the first one, the next
    /// becomes the first.
    pub fn remove_material(&mut self, name: &str) -> Result<()> {
        let key = self.material_key(Some(name))?;
        let used: Vec<&str> = self.plies.iter().filter(|p| p.variants.iter().any(|v| v.material == key)).map(|p| p.shape.name.as_str()).collect();
        if !used.is_empty() {
            let more = if used.len() > 6 { format!(" and {} more", used.len() - 6) } else { String::new() };
            bail!("{name} still has plies: {}{more}. Give their angles another material first.", used[..used.len().min(6)].join(", "));
        }
        ensure!(self.multi(), "a project needs a material; choose another one instead of removing it");
        self.with_materials(|p| {
            match key {
                Some(k) => p.job.more_materials.retain(|x| x.material.name != k),
                None => {
                    // Steps still on the first material would now read as the
                    // next one, so an order with any has to be checked again.
                    for l in &mut p.layups {
                        if l.steps.iter().any(|s| matches!(s, Step::Ply { material: None, .. })) {
                            l.confirmed = false;
                        }
                    }
                    let next = p.job.more_materials.remove(0);
                    p.retag(&next.material.name, None);
                    p.job.material = Some(next.material);
                    p.job.roll = next.roll;
                }
            }
            Ok(())
        })
    }

    /// Cuts every angle of these plies from a material.
    pub fn set_ply_material(&mut self, ids: &[u64], name: &str) -> Result<()> {
        let key = self.material_key(Some(name))?;
        for &id in ids {
            self.ply(id)?;
        }
        for p in self.plies.iter_mut().filter(|p| ids.contains(&p.id)) {
            for v in &mut p.variants {
                v.material = key.clone();
            }
        }
        Ok(())
    }

    /// Runs a change of the materials; nothing is changed when it fails.
    fn with_materials(&mut self, f: impl FnOnce(&mut Project) -> Result<()>) -> Result<()> {
        let mut next = self.clone();
        f(&mut next)?;
        next.check_materials()?;
        *self = next;
        Ok(())
    }

    fn retag(&mut self, from: &str, to: Option<&str>) {
        let rows = self.plies.iter_mut().flat_map(|p| &mut p.variants).map(|v| &mut v.material);
        let steps = self.layups.iter_mut().flat_map(|l| &mut l.steps).filter_map(|s| match s {
            Step::Ply { material, .. } => Some(material),
            Step::Work { .. } => None,
        });
        for m in rows.chain(steps) {
            if m.as_deref() == Some(from) {
                *m = to.map(Into::into);
            }
        }
    }

    // ---- results: one per material

    /// Which of the results made on `names` belongs to each material (at least
    /// one entry). A result on a material that is gone is shown, as out of
    /// date, where there is no other: after choosing another material the old
    /// layout stays in view until the next nest.
    pub fn match_results(&self, names: &[&str]) -> Vec<Option<usize>> {
        let slots = self.slots();
        let mut lost: Vec<usize> = (0..names.len()).filter(|&i| !slots.iter().any(|s| s.material.name == names[i])).collect();
        let mut out: Vec<Option<usize>> = slots.iter().map(|s| names.iter().position(|n| *n == s.material.name)).collect();
        if out.is_empty() {
            out.push(None);
        }
        for o in out.iter_mut().filter(|o| o.is_none()) {
            if !lost.is_empty() {
                *o = Some(lost.remove(0));
            }
        }
        out
    }

    /// Every stored result.
    pub fn results(&self) -> impl Iterator<Item = &NestResult> {
        self.result.iter().chain(&self.more_results)
    }

    pub fn take_results(&mut self) -> Vec<NestResult> {
        self.result.take().into_iter().chain(std::mem::take(&mut self.more_results)).collect()
    }

    /// Stores results, the first material's in `result`.
    pub fn set_results(&mut self, mut list: Vec<NestResult>) {
        let names: Vec<&str> = list.iter().map(|r| r.layout.material.name.as_str()).collect();
        let first = self.match_results(&names)[0];
        self.result = first.map(|i| list.remove(i));
        self.more_results = list;
    }
}
