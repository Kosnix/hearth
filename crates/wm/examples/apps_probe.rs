//! Liste les « Programmes ouverts » vus par Hearth : `cargo run -p wm --example apps_probe`.
//! `-- close <exe>` / `-- kill <exe>` : ferme (poliment / de force) le programme de cet exécutable.
fn main() {
    let launchers = ["steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "epicwebhelper.exe", "galaxyclient.exe"];
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list = wm::apps::apps(&launchers);
    if let [action, exe] = &args[..] {
        for a in list.iter().filter(|a| &a.exe == exe) {
            match action.as_str() {
                "close" => println!("close {} -> {}", a.pid, wm::apps::close(a)),
                _ => {
                    wm::apps::kill(a);
                    println!("kill {}", a.pid);
                }
            }
        }
        return;
    }
    for a in list {
        println!("{:>6} {:<28} {:<26} {:>5} Mo  fen={} lanceur={} pids={}", a.pid, a.name, a.exe, a.mem / 1_048_576, a.windows.len(), a.launcher, a.pids.len());
    }
}
