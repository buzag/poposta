//! PoPosta domain logic that does not touch the network or the database:
//! Gmail-style search parsing, reply recipients, plus-address labels,
//! signature placeholders, template rules, display helpers, mail
//! classification, the DNS zone file of a mail domain, reading mbox files
//! (Gmail import) and the compose window's geometry.

pub mod classify;
pub mod display;
pub mod mbox;
pub mod recipients;
pub mod search;
pub mod subaddress;
pub mod signature;
pub mod template;
pub mod useragent;
pub mod window;
pub mod zone;
