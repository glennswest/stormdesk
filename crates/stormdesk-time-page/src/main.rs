//! The Date & Time page as the program that `stormsettings` starts.
#![forbid(unsafe_code)]

use stormdesk_time_page::page::TimePage;
use stormdesk_time_page::service::SOCKET;

fn main() -> std::io::Result<()> {
    stormsettings_api::serve(TimePage::new(SOCKET.into()))
}
