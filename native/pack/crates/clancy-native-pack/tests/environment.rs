use clancy_native_pack::{Card, set_card};
use clancy_native_shader::emit::rr_enabled;

#[test]
fn a_pack_is_the_same_whatever_the_environment_says_of_ray_reconstruction() {
    // SAFETY: this program has one test, and nothing else has begun.
    unsafe { std::env::set_var("CLANCY_RR", "1") };
    assert!(rr_enabled(), "the converter asks the environment");
    set_card(Card { nvidia: true, amd: false, rdna2: false, rdna3: false, lanes: 32, rays: true, barycentrics: true });
    assert!(!rr_enabled(), "a pack's programs come out as they do for Ray Reconstruction in Classic");
}
