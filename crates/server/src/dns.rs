//! DNS lookups for the health checks, operator commands, DMARC reports and
//! sender logos. A thin layer over hickory-resolver, whose API changes from
//! release to release: only this file needs to follow it.
//!
//! Every lookup tells "no such record" (an empty answer) apart from "the
//! lookup failed" (an error), which the checks report differently.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use hickory_resolver::config::{NameServerConfig, ResolveHosts, ResolverConfig, ResolverOpts};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::net::NetError;
use hickory_resolver::proto::rr::RData;
use hickory_resolver::TokioResolver;

pub type Resolver = TokioResolver;

/// The system's resolver (resolv.conf). `fresh`: no cache, so a record that
/// was just fixed shows as fixed on the next run.
pub fn system(fresh: bool, timeout: Duration) -> Option<Resolver> {
    let (cfg, mut opts) = hickory_resolver::system_conf::read_system_conf().ok()?;
    if fresh {
        opts.cache_size = 0;
    }
    opts.timeout = timeout;
    build(cfg, opts)
}

/// A resolver that asks only these servers (a zone's own nameservers), once
/// each, without cache or hosts file.
pub fn servers(ips: &[IpAddr], timeout: Duration) -> Option<Resolver> {
    let mut opts = ResolverOpts::default();
    opts.cache_size = 0;
    opts.timeout = timeout;
    opts.attempts = 1;
    opts.use_hosts_file = ResolveHosts::Never;
    let cfg = ResolverConfig::from_name_servers(ips.iter().map(|ip| NameServerConfig::udp_and_tcp(*ip)).collect());
    build(cfg, opts)
}

fn build(cfg: ResolverConfig, opts: ResolverOpts) -> Option<Resolver> {
    Resolver::builder_with_config(cfg, TokioRuntimeProvider::default()).with_options(opts).build().ok()
}

/// Ok(answer), Ok(empty) when the name or record doesn't exist, Err otherwise.
fn answer<T>(res: Result<hickory_resolver::lookup::Lookup, NetError>, pick: impl Fn(&RData) -> Option<T>) -> Result<Vec<T>, String> {
    match res {
        Ok(l) => Ok(l.answers().iter().filter_map(|r| pick(&r.data)).collect()),
        Err(e) if e.is_no_records_found() => Ok(vec![]),
        Err(e) => Err(e.to_string()),
    }
}

fn host(name: &hickory_resolver::proto::rr::Name) -> String {
    name.to_utf8().trim_end_matches('.').to_lowercase()
}

/// TXT records, each with its strings joined.
pub async fn txt(r: &Resolver, name: &str) -> Result<Vec<String>, String> {
    answer(r.txt_lookup(fqdn(name)).await, |d| match d {
        RData::TXT(t) => Some(t.txt_data.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect()),
        _ => None,
    })
}

/// MX hosts, lowercase and without the final dot.
pub async fn mx(r: &Resolver, name: &str) -> Result<Vec<String>, String> {
    answer(r.mx_lookup(fqdn(name)).await, |d| match d {
        RData::MX(m) => Some(host(&m.exchange)),
        _ => None,
    })
}

/// Nameserver hosts of a zone.
pub async fn ns(r: &Resolver, name: &str) -> Result<Vec<String>, String> {
    answer(r.ns_lookup(fqdn(name)).await, |d| match d {
        RData::NS(n) => Some(host(&n.0)),
        _ => None,
    })
}

/// IPv4 addresses (A records).
pub async fn a(r: &Resolver, name: &str) -> Result<Vec<Ipv4Addr>, String> {
    answer(r.ipv4_lookup(fqdn(name)).await, |d| match d {
        RData::A(a) => Some(a.0),
        _ => None,
    })
}

/// Reverse DNS (PTR) names of an address; empty when none or on failure.
pub async fn ptr(r: &Resolver, ip: IpAddr) -> Vec<String> {
    answer(r.reverse_lookup(ip).await, |d| match d {
        RData::PTR(p) => Some(host(&p.0)),
        _ => None,
    })
    .unwrap_or_default()
}

/// IPv4 and IPv6 addresses of a host; empty when none or on failure.
pub async fn ips(r: &Resolver, name: &str) -> Vec<IpAddr> {
    r.lookup_ip(fqdn(name)).await.map(|l| l.iter().collect()).unwrap_or_default()
}

/// A fully qualified name (final dot), so no search domain is tried.
fn fqdn(name: &str) -> String {
    if name.ends_with('.') { name.to_string() } else { format!("{name}.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(fqdn("example.com"), "example.com.");
        assert_eq!(fqdn("example.com."), "example.com.");
    }
}
