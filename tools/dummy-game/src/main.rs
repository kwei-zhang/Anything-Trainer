use std::io::{self, BufRead, Write};

use dummy_game::{Game, HELP, Outcome};

fn main() -> io::Result<()> {
    let mut game = Game::new();
    game.publish();

    let mut out = io::stdout().lock();
    writeln!(out, "dummy-game ready pid={}", std::process::id())?;
    writeln!(out, "{HELP}")?;
    writeln!(out, "{}", game.status())?;
    out.flush()?;

    for line in io::stdin().lock().lines() {
        match game.execute(&line?) {
            Outcome::Reply(reply) => writeln!(out, "{reply}")?,
            Outcome::Quit => break,
        }
        out.flush()?;
    }
    Ok(())
}
