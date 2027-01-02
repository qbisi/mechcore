def configure(rules, index):
    return {
        "technology_repeat_step": 200,
        "reinforce_decline": 50,
        "round_supply": {
            "first": 200,
            "increase": 200,
            "max": 4000,
        },
    }
