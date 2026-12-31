//! Closes the Start menu, if it is open: what the Launchpad does after a Win
//! tap. Run it while Start is up.

fn main() {
    println!("start in front: {}", muelle_shell::start_menu::in_front());
    let mut asked = 0;
    for _ in 0..30 {
        if muelle_shell::start_menu::dismiss() {
            asked += 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
        if !muelle_shell::start_menu::in_front() {
            break;
        }
    }
    println!(
        "asked {asked} time(s), still in front: {}",
        muelle_shell::start_menu::in_front()
    );
}
