//! Manual check: routes a playing `afplay` through a tap at 50% and reports whether it starts.
#[path = "../src/audio.rs"]
#[allow(dead_code)]
mod audio;

fn main() {
    let mut player = std::process::Command::new("afplay")
        .args(["-v", "0.1", "/tmp/sine.wav"])
        .spawn()
        .expect("afplay");
    std::thread::sleep(std::time::Duration::from_millis(800));
    let procs: Vec<_> = audio::processes().into_iter().filter(|p| p.pid == player.id() as i32).collect();
    println!("afplay process objects: {}, playing: {:?}", procs.len(), procs.iter().map(|p| p.playing).collect::<Vec<_>>());
    println!("outputs: {:?}", audio::output_devices().iter().map(|d| &d.name).collect::<Vec<_>>());
    let ids: Vec<_> = procs.iter().map(|p| p.id).collect();
    match audio::Route::new(&ids, 0, 0.5) {
        Ok(route) => {
            std::thread::sleep(std::time::Duration::from_secs(2));
            println!("route OK");
            drop(route);
        }
        Err(e) => println!("route ERR: {e}"),
    }
    let _ = player.kill();
}
