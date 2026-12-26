//! Physical placement and domain-dependent stat overlays can change independently.

use super::*;
use crate::data::Index;
use mechcore_document::behaviors::FsmDomain;

impl Actor {
    pub(in crate::fight) fn resolve_domain(&self, target: FsmDomain) -> UnitDomain {
        match (target, self.rules.domain) {
            (FsmDomain::Base, base) => base,
            (FsmDomain::Opposite, UnitDomain::Ground) => UnitDomain::Air,
            (FsmDomain::Opposite, UnitDomain::Air) => UnitDomain::Ground,
        }
    }

    pub(in crate::fight) fn set_physical_domain(&mut self, target: FsmDomain) {
        let domain = self.resolve_domain(target);
        if self.domain != domain {
            self.domain = domain;
            self.placed_domain = domain;
        }
    }

    /// Refresh life after each max-life correction and rebuild skill data last.
    pub(in crate::fight) fn set_modifier_domain(
        &mut self,
        target: FsmDomain,
        step: u64,
    ) -> Result<()> {
        let domain = self.resolve_domain(target);
        let before = self.modifier_domain;
        if before == domain {
            return Ok(());
        }
        self.modifier_domain = domain;
        if self.placement.effects.domain_corrections.is_empty() {
            return Ok(());
        }
        for (held_in, channel, entry) in self.placement.effects.domain_corrections.clone() {
            let overlay = self.stats.overlays.channel(channel);
            if held_in == before {
                overlay.remove(entry);
            } else if held_in == domain {
                overlay.write(entry);
            }
            if entry.index == Index::MaxLife {
                self.refresh_life_data()?;
            }
        }
        self.refresh_life_data()?;
        self.refresh_common_skill_data(step, true)
    }
}
