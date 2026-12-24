//! A person at their terminal, for the tests of what only a person decides.

use std::process::Command;

/// `program` as a person runs it: in a session of the system that begins with it, below this test.
/// Whoever started the test may have ended (`nohup`, a runner's service), and then nobody could say
/// who runs what the test starts (`platform::Above::starter_unknown`).
pub fn command(program: &str) -> Command {
    if platform::Os::current() == platform::Os::Windows {
        return Command::new(program);
    }
    let mut command = Command::new("perl");
    let run = "setsid(); exec { $ARGV[0] } @ARGV or die $!";
    command.args(["-MPOSIX=setsid", "-e", run, program]);
    command
}
