// Tests of `--bind-iface`: key parsing, the default-route pickers on sample route tables, binding to the loopback device.
use super::routes::{is_tunnel, pick_netstat, pick_proc_route};
use super::*;
use crate::cli::argv::parse_argv;

fn choice(words: &[&str]) -> Result<Option<Choice>, String> {
    let argv = words.iter().map(|w| (*w).to_owned()).collect();
    parse_choice(&parse_argv(argv).expect("argv parses"))
}

mod key {
    use super::*;

    #[test]
    fn a_name_is_taken_as_is() {
        assert_eq!(
            choice(&["--bind-iface", "en2"]),
            Ok(Some(Choice::Name("en2".into())))
        );
    }

    #[test]
    fn equals_form_works() {
        assert_eq!(
            choice(&["--bind-iface=eth1"]),
            Ok(Some(Choice::Name("eth1".into())))
        );
    }

    #[test]
    fn auto_is_the_automatic_choice() {
        assert_eq!(choice(&["--bind-iface", "auto"]), Ok(Some(Choice::Auto)));
    }

    #[test]
    fn absent_key_changes_nothing() {
        assert_eq!(choice(&["--live", "3000"]), Ok(None));
        assert_eq!(choice(&["--no-bind-iface"]), Ok(None));
    }

    #[test]
    fn missing_value_is_an_error() {
        assert!(choice(&["--bind-iface"]).is_err());
        assert!(choice(&["--bind-iface", "--live", "3000"]).is_err());
        assert!(choice(&["--bind-iface="]).is_err());
    }
}

mod netstat {
    use super::*;

    const PLAIN: &str = "Routing tables\n\nInternet:\n\
Destination        Gateway            Flags               Netif Expire\n\
default            192.0.2.1          UGScg                 en2       \n\
default            link#9            UCSIg           bridge7      !\n\
10.0.0/24          link#9            UC              bridge7      !\n";

    const VPN: &str = "Destination        Gateway            Flags               Netif Expire\n\
0/1                10.8.0.1           UGScg                utun       \n\
default            192.0.2.1          UGScIg                en2       \n\
128.0/1            10.8.0.1           UGSc                 utun       \n";

    #[test]
    fn plain_default_row_is_taken() {
        assert_eq!(pick_netstat(PLAIN), Ok("en2".to_owned()));
    }

    #[test]
    fn vpn_rows_0_1_and_128_1_are_not_default() {
        assert_eq!(pick_netstat(VPN), Ok("en2".to_owned()));
    }

    #[test]
    fn default_into_a_tunnel_is_skipped() {
        let text = "default 10.8.0.1 UGScg utun\ndefault 192.0.2.1 UGScIg en1\n";
        assert_eq!(pick_netstat(text), Ok("en1".to_owned()));
    }

    #[test]
    fn unscoped_gateway_row_beats_a_scoped_one() {
        let text = "default 192.0.2.9 UGScIg en5\ndefault 192.0.2.1 UGScg en2\n";
        assert_eq!(pick_netstat(text), Ok("en2".to_owned()));
    }

    #[test]
    fn only_tunnels_is_an_error() {
        assert!(pick_netstat("default 10.8.0.1 UGScg utun\n").is_err());
        assert!(pick_netstat("").is_err());
    }
}

mod proc_route {
    use super::*;

    const HEAD: &str =
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";

    fn table(rows: &[&str]) -> String {
        format!("{HEAD}{}\n", rows.join("\n"))
    }

    #[test]
    fn lowest_metric_default_wins() {
        let text = table(&[
            "wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0",
            "eth0\t00000000\t0100A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0",
            "eth0\t0000A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0",
        ]);
        assert_eq!(pick_proc_route(&text), Ok("eth0".to_owned()));
    }

    #[test]
    fn tunnel_default_is_skipped() {
        let text = table(&[
            "tun0\t00000000\t0100000A\t0003\t0\t0\t0\t00000000\t0\t0\t0",
            "wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0",
        ]);
        assert_eq!(pick_proc_route(&text), Ok("wlan0".to_owned()));
    }

    #[test]
    fn split_default_and_down_routes_do_not_count() {
        let text = table(&[
            "eth0\t00000000\t0100A8C0\t0002\t0\t0\t1\t00000000\t0\t0\t0",
            "eth0\t00000000\t0100A8C0\t0003\t0\t0\t1\t00000080\t0\t0\t0",
        ]);
        assert!(pick_proc_route(&text).is_err());
    }

    #[test]
    fn no_rows_is_an_error() {
        assert!(pick_proc_route(HEAD).is_err());
    }
}

#[test]
fn tunnel_names() {
    for name in ["utun", "tun0", "ipsec0", "wg0", "ppp0"] {
        assert!(is_tunnel(name), "{name}");
    }
    for name in ["en2", "eth0", "wlan0", "bridge7", "lo0"] {
        assert!(!is_tunnel(name), "{name}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod sockets {
    use super::*;

    const LOOP: &str = if cfg!(target_os = "macos") {
        "lo0"
    } else {
        "lo"
    };

    #[test]
    fn loopback_binding_gives_a_working_socket() {
        let index = interface_index(LOOP).expect("loopback has an index");
        let a = bind_to(LOOP, index, "127.0.0.1:0".parse().unwrap()).expect("bind a");
        let b = bind_to(LOOP, index, "127.0.0.1:0".parse().unwrap()).expect("bind b");
        b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        a.send_to(b"ping", b.local_addr().unwrap()).expect("send");
        let mut buf = [0u8; 8];
        let (n, from) = b.recv_from(&mut buf).expect("receive");
        assert_eq!(&buf[..n], b"ping");
        assert_eq!(from, a.local_addr().unwrap());
    }

    #[test]
    fn unknown_interface_is_an_error_naming_it() {
        let error = interface_index("nosuchif9").expect_err("no such interface");
        assert!(error.to_string().contains("nosuchif9"), "{error}");
        let message = setup(&Choice::Name("nosuchif9".into())).expect_err("setup fails");
        assert!(message.contains("nosuchif9"), "{message}");
    }
}

#[tokio::test]
async fn watch_reports_a_changed_interface() {
    let message = watch("en2".into(), Duration::from_millis(10), || Ok("en1".into())).await;
    assert!(
        message.contains("en2") && message.contains("en1"),
        "{message}"
    );
}

#[tokio::test]
async fn watch_reports_a_vanished_interface() {
    let message = watch("en2".into(), Duration::from_millis(10), || {
        Err("none".into())
    })
    .await;
    assert!(
        message.contains("en2") && message.contains("none"),
        "{message}"
    );
}

#[tokio::test]
async fn watch_keeps_waiting_while_the_interface_stays() {
    let waiting = watch("en2".into(), Duration::from_millis(10), || Ok("en2".into()));
    let early = tokio::time::timeout(Duration::from_millis(100), waiting).await;
    assert!(early.is_err(), "must not finish while nothing changes");
}
