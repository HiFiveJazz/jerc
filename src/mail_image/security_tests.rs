use super::{image_host, public_image_ip};
use std::net::IpAddr;

#[test]
fn remote_images_reject_unsafe_schemes_hosts_and_ports() {
    for url in [
        "http://example.com/pic.png",
        "https://127.0.0.1/pic.png",
        "https://[::1]/pic.png",
        "https://localhost/pic.png",
        "https://printer.local/pic.png",
        "https://internal.test/pic.png",
        "https://user:pass@example.com/pic.png",
        "https://example.com:8443/pic.png",
    ] {
        assert!(image_host(url).is_err(), "should reject {url}");
    }
    assert_eq!(
        image_host("https://cdn.example.org/pic.png").unwrap(),
        "cdn.example.org"
    );
}

#[test]
fn remote_images_reject_private_dns_answers() {
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "192.168.1.1",
        "100.64.0.1",
        "169.254.169.254",
        "172.20.1.1",
        "198.18.0.1",
        "192.0.2.1",
        "::1",
        "fc00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "2001:db8::1",
    ] {
        assert!(!public_image_ip(ip.parse::<IpAddr>().unwrap()), "{ip}");
    }
    assert!(public_image_ip("8.8.8.8".parse().unwrap()));
    assert!(public_image_ip("2606:4700:4700::1111".parse().unwrap()));
}
