//! Prints how a recording's camera and cursor move, for tuning the feel.
//! cargo run --release -p studio-core --example motion -- demo/recording
use studio_core::{project::Project, recording::Recording, Timeline};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("usage: motion <recording>");
    let rec = Recording::load(dir.as_ref())?;
    let smooth = Timeline::new(&rec, &Project::default(), 1920, 1080);
    let mut raw = Project::default();
    raw.cursor.smoothing = 0.0;
    let raw = Timeline::new(&rec, &raw, 1920, 1080);

    let dt = 1.0 / 60.0;
    let mut fastest = (0.0, 0.0);
    println!("time  zoom  pan (views/s)");
    for i in 1..(rec.meta.duration * 60.0) as usize {
        let t = i as f64 * dt;
        let (a, b) = (smooth.at(t - dt).camera, smooth.at(t).camera);
        let speed = (b.centre - a.centre).length() / b.width / dt;
        if speed > fastest.0 {
            fastest = (speed, t);
        }
        if i % 30 == 0 {
            println!("{t:4.1}  {:.2}  {speed:.2}", 1.0 / b.width);
        }
    }
    let shake = |tl: &Timeline| -> f64 {
        (2..(rec.meta.duration * 60.0) as usize)
            .map(|i| {
                let p = |k: usize| tl.at((i - k) as f64 * dt).cursor;
                (p(0) - p(1) * 2.0 + p(2)).length()
            })
            .sum()
    };
    println!("fastest pan: {:.2} views/s at {:.2}s", fastest.0, fastest.1);
    println!(
        "cursor shake left after smoothing: {:.0}%",
        100.0 * shake(&smooth) / shake(&raw)
    );
    Ok(())
}
