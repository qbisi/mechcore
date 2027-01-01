use mechcore_document::Position;

use super::*;

fn sniper(x: i32, y: i32) -> Action {
    Action::BuyUnit {
        unit: StandardMode::test_reference()
            .rules
            .unit_id_from_type("sniper")
            .unwrap(),
        position: Some(Position { x, y }),
        rotated: false,
    }
}

fn movement(index: i32, x: i32, y: i32) -> Action {
    Action::MoveUnit {
        index,
        position: Position { x, y },
        rotated: true,
    }
}

fn normalize(actions: &[Action], red: bool) -> Result<Vec<Action>, String> {
    let mode = StandardMode::test_reference();
    let opened = SideState {
        supply: 10000,
        unlocked_units: vec![mode.rules.unit_id_from_type("sniper").unwrap()],
        tower_strengthen_levels: vec![0, 0],
        ..Default::default()
    };
    normalize_turn_side(mode, None, 5, &opened, actions, None, red)
}

#[test]
fn keeps_positioned_purchase_last_pose_and_concession() {
    for red in [false, true] {
        let y = -200; // Both sides use local coordinates.
        let actions = [
            sniper(0, y),
            movement(0, 40, y),
            movement(0, 80, y),
            movement(0, 0, y),
            Action::Concede,
        ];
        let result = normalize(&actions, red).unwrap();
        assert_eq!(result, [sniper(0, y), movement(0, 0, y), Action::Concede]);
        assert_eq!(normalize(&result, red).unwrap(), result);
    }
}

#[test]
fn crossings_separate_runs_even_when_returning_to_the_start() {
    let actions = [
        sniper(0, -200),
        movement(0, 40, -200),
        movement(0, 330, 50),
        movement(0, 330, 100),
        movement(0, 330, 150),
        movement(0, 0, -200),
        movement(0, 80, -200),
    ];
    let mut expected = actions.to_vec();
    expected.remove(3);
    assert_eq!(normalize(&actions, false).unwrap(), expected);
}

#[test]
fn purchases_and_other_formations_interrupt_runs() {
    let actions = [
        sniper(0, -200),
        movement(0, 40, -200),
        sniper(-100, -200),
        movement(0, 80, -200),
        movement(1, -60, -200),
        movement(0, 120, -200),
    ];
    assert_eq!(normalize(&actions, false).unwrap(), actions);
}

#[test]
fn rejects_illegal_intermediate_positions_and_actions_after_concession() {
    let actions = [
        sniper(0, -200),
        sniper(40, -200),
        movement(0, 40, -200),
        movement(0, 80, -200),
    ];
    assert!(
        normalize(&actions, false)
            .unwrap_err()
            .contains("action[2]")
    );
    assert!(normalize(&[Action::Concede, sniper(0, -200)], false).is_err());
}
