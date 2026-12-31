def configure(mode):
    mode.economy.set_technology_repeat_step(200)
    mode.economy.set_reinforce_decline(50)
    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)
