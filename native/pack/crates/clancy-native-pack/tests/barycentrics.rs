//! Whether the converter knows of a card without barycentrics.
use clancy_native_pack::{Card, set_card};
use clancy_native_shader::emit::{host_barycentrics, host_sparing_barycentrics};

/// (A program of its own: what a card can do is set for the whole process.)
#[test]
fn the_converter_knows_whether_the_card_has_barycentrics() {
    let arc = Card { nvidia: false, amd: false, rdna2: false, rdna3: false, lanes: 32, rays: true, barycentrics: false };
    let known = |card| {
        set_card(card);
        // Whether they are there, and whether those nobody reads are left out.
        [host_barycentrics(), host_sparing_barycentrics()]
    };
    assert_eq!(known(arc), [false, true]);
    assert_eq!(known(Card { barycentrics: true, ..arc }), [true, true]);
    let rtx = Card { nvidia: true, ..arc };
    assert_eq!(known(rtx), [false, true], "one that is to do without");
    assert_eq!(known(Card { barycentrics: true, ..rtx }), [true, false]);
}
