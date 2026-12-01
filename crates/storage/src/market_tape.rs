//! Owner: BE-MARKET4. Tape wording of a Market run. Fixture sessions carry their own gateway tape
//! templates (prototype copy, "Paper gateway"); a Market run has no fixture, and it may trade on
//! Alpaca paper or Alpaca live, so its templates name the venue neutrally. Same keys, placeholders
//! and roles as the fixture templates (role -1 = gateway, 7 = position monitor); the bar is the
//! run's current session minute, set by the caller.
use domain::enums::TapeKind;
use domain::fixture::TapeTemplate;

pub fn template(name: &str) -> Option<TapeTemplate> {
    let (role, kind, title, detail) = match name {
        "order.acknowledged" => (
            -1,
            TapeKind::Order,
            "Entry submitted",
            "The venue accepted a limit order for {qty} shares. Acknowledgement precedes any change in position.",
        ),
        "fill.partial" => (
            -1,
            TapeKind::Buy,
            "Entry partially filled",
            "{fill_qty} shares bought at {price}. The remaining {leaves_qty} shares are still working.",
        ),
        "fill.entry_complete" => (
            -1,
            TapeKind::Buy,
            "Entry completed",
            "{fill_qty} shares bought at {price}. Total position is {held_qty} shares.",
        ),
        "exit.scale_out" => (
            7,
            TapeKind::Decision,
            "Target 1 reached",
            "The close reached the {trigger} scale-out threshold. Submitted a sell for {qty} shares.",
        ),
        "fill.first_exit" => (
            -1,
            TapeKind::Sell,
            "Target 1 filled",
            "{fill_qty} shares sold at {price}. The monitor continues supervising the remaining {held_qty} shares.",
        ),
        "exit.trailing" => (
            7,
            TapeKind::Decision,
            "Stop triggered",
            "The close crossed {trigger} after the scale-out. Submitted an exit for the remaining position.",
        ),
        // Ennead_8 Target 2. Kind `Decision`, like the Target 1 and trailing rows (rulings §16).
        "exit.final_target" => (
            7,
            TapeKind::Decision,
            "Target 2 reached",
            "The close of {close} reached {trigger}. Selling the last {qty} shares at market.",
        ),
        "fill.closed" => (
            -1,
            TapeKind::Sell,
            "Position closed",
            "{fill_qty} shares sold at {price}. The position is flat.",
        ),
        "approval.declined" => (
            -1,
            TapeKind::Gate,
            "Proposal declined",
            "No order was sent.",
        ),
        "run.abstained" => (-1, TapeKind::Gate, "Entry blocked", "{gate_message}"),
        _ => return None,
    };
    Some(TapeTemplate {
        role,
        kind,
        title: title.into(),
        detail: detail.into(),
        bar: None,
    })
}
