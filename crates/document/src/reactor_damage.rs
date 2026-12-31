//! What a fight's survivors take off the other side's reactor core, backed by
//! [`mechcore_modpack::reactor_damage`].

use crate::CompiledCatalog;

pub use mechcore_modpack::reactor_damage::{ReactorDamageTable as Table, Survivor, damage};

/// The Lv1..Lv9 per-member reactor damage scores for a unit type ID.
#[must_use]
pub fn scores(unit_id: u32) -> Option<Vec<i32>> {
    CompiledCatalog::with_current(|catalog| {
        catalog.reactor_damage.scores(unit_id).map(<[i32]>::to_vec)
    })
}

/// Evaluates one surviving unit's reactor score against the scoped catalog.
///
/// # Errors
///
/// Returns why a score cannot be answered: the type has no row, or the row
/// scores levels differently and the unit's level is not known.
pub fn score(unit: Survivor) -> Result<i64, String> {
    CompiledCatalog::with_current(|catalog| catalog.reactor_damage.score(unit))
}

/// A side's score: the sum of its survivors' scores.
///
/// # Errors
///
/// Returns the first survivor whose score cannot be answered.
pub fn side_score(survivors: impl IntoIterator<Item = Survivor>) -> Result<i64, String> {
    survivors.into_iter().map(score).sum()
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::{Survivor, Table, damage, score, side_score};

    const FORTRESS: u32 = 1;
    const WASP: u32 = 6;
    const CRAWLER: u32 = 10;

    fn table() -> &'static Table {
        &crate::CompiledCatalog::test_mechabellum().reactor_damage
    }

    fn deployed(unit_type: u32) -> Survivor {
        Survivor {
            unit_type,
            level: Some(1),
            support: false,
            reborn: false,
            team_changed: false,
        }
    }

    #[test]
    fn every_rate_is_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let table = table();
        for rate in [
            table.support_rate(),
            table.rebirth_rate(),
            table.team_changed_rate(),
        ] {
            assert_eq!(rate, 1 << 30);
        }
    }

    #[test]
    fn a_deployed_unit_scores_its_row() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert_eq!(score(deployed(FORTRESS)), Ok(350));
        assert_eq!(score(deployed(CRAWLER)), Ok(4));
    }

    #[test]
    fn a_summoned_unit_scores_a_quarter_floored() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let summoned = Survivor {
            support: true,
            ..deployed(WASP)
        };
        assert_eq!(score(summoned), Ok(4));
        let crawler = Survivor {
            support: true,
            ..deployed(CRAWLER)
        };
        assert_eq!(score(crawler), Ok(1));
    }

    #[test]
    fn a_controlled_unit_scores_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let controlled = Survivor {
            team_changed: true,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(controlled), Ok(87));
        let both = Survivor {
            support: true,
            ..controlled
        };
        assert_eq!(score(both), Ok(21));
    }

    #[test]
    fn a_reborn_unit_scores_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let reborn = Survivor {
            reborn: true,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(reborn), Ok(87));
        let summoned = Survivor {
            support: true,
            ..reborn
        };
        assert_eq!(score(summoned), Ok(21));
        let wasp = Survivor {
            support: true,
            reborn: true,
            ..deployed(WASP)
        };
        assert_eq!(score(wasp), Ok(1));
    }

    #[test]
    fn a_level_is_read_as_the_table_reads_it() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let unknown = Survivor {
            level: None,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(unknown), Ok(350));
        let past = Survivor {
            level: Some(12),
            ..deployed(FORTRESS)
        };
        assert_eq!(score(past), Ok(350));
        assert!(score(deployed(999_999)).is_err());
    }

    #[test]
    fn one_side_with_survivors_damages_the_other() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let blue = side_score([deployed(FORTRESS), deployed(CRAWLER)]).unwrap();
        assert_eq!(blue, 354);
        assert_eq!(damage(blue, 0), (0, 354));
        assert_eq!(damage(0, 17), (17, 0));
    }
}
