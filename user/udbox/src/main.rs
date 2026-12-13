#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::CStr;
use libudin::env::Environment;
use libudin::path;
use libudin::Errno;

#[no_mangle]
pub extern "C" fn main(argc: usize, argv: *const *const u8, envp: *const *const u8) -> i32 {
    let arguments = match copy_arguments(argc, argv) {
        Ok(arguments) => arguments,
        Err(status) => return status,
    };
    if arguments.is_empty() {
        return report("udbox: missing applet name");
    }
    // SAFETY: `_start` receives the kernel-created null-terminated envp vector.
    let environment = match unsafe { Environment::from_envp(envp) } {
        Ok(environment) => environment,
        Err(error) => {
            libudin::println!("udbox: invalid environment (errno {})", error.0);
            return 2;
        }
    };
    let invoked_as = arguments[0].rsplit('/').next().unwrap_or(&arguments[0]);
    let (name, args) = if invoked_as == "udbox" {
        let Some(name) = arguments.get(1) else {
            return report("udbox: usage: udbox APPLET [ARG...]");
        };
        (name.as_str(), &arguments[2..])
    } else {
        (invoked_as, &arguments[1..])
    };
    match dispatch(name, args, &environment) {
        Ok(status) => status,
        Err(message) => report(message),
    }
}

fn copy_arguments(argc: usize, argv: *const *const u8) -> Result<Vec<String>, i32> {
    if argc > 32 || (argc != 0 && argv.is_null()) {
        return Err(2);
    }
    let mut arguments = Vec::new();
    for index in 0..argc {
        // SAFETY: The kernel builds a valid argument pointer vector.
        let pointer = unsafe { *argv.add(index) };
        if pointer.is_null() {
            return Err(2);
        }
        // SAFETY: The kernel constructs each argument as a NUL-terminated string.
        let bytes = unsafe { CStr::from_ptr(pointer.cast()) }.to_bytes();
        let value = core::str::from_utf8(bytes).map_err(|_| 2)?;
        arguments.push(value.to_string());
    }
    Ok(arguments)
}

fn dispatch(name: &str, args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    match name {
        "ls" => list_directory(args, environment),
        "cat" => cat(args, environment),
        "mkdir" => mutate_paths(args, environment, libudin::mkdir, "mkdir"),
        "rmdir" => mutate_paths(args, environment, libudin::rmdir, "rmdir"),
        "rm" => mutate_paths(args, environment, libudin::unlink, "rm"),
        "cp" => copy_file(args, environment, false),
        "mv" => copy_file(args, environment, true),
        "touch" => touch(args, environment),
        "stat" => show_stat(args, environment),
        "grep" => grep(args, environment),
        "wc" => word_count(args, environment),
        "ip" => ip_command(args),
        "ping" => ping_command(args),
        "dhcp" => dhcp_command(args),
        "nslookup" => nslookup_command(args),
        "ntpdate" => ntpdate_command(args),
        "nc" => nc_command(args),
        "clock" => clock_command(args),
        "sync" => {
            libudin::sync().map_err(|_| "sync: filesystem flush failed")?;
            output(b"synced\n");
            Ok(0)
        }
        "uptime" => {
            let milliseconds = libudin::uptime_ms().map_err(|_| "uptime: syscall failed")?;
            output(format!("uptime: {milliseconds} ms\n").as_bytes());
            Ok(0)
        }
        "uname" => {
            if args.iter().any(|arg| arg == "-a") {
                output(b"UdinOS x86_64\n");
            } else {
                output(b"UdinOS\n");
            }
            Ok(0)
        }
        "echo" => {
            for (index, argument) in args.iter().enumerate() {
                if index != 0 {
                    output(b" ");
                }
                output(argument.as_bytes());
            }
            output(b"\n");
            Ok(0)
        }
        _ => Err("udbox: unknown applet"),
    }
}

fn ip_command(args: &[String]) -> Result<i32, &'static str> {
    match args {
        [command] if command == "selftest" => network_selftest(),
        [command] if command == "addr" => {
            let mut info = libudin::NetInfo::default();
            if let Err(error) = libudin::net_info(&mut info) {
                libudin::println!("ip: network interface unavailable (errno {})", error.0);
                return Ok(1);
            }
            output(
                format!(
                    "link {} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n",
                    if info.link_up != 0 { "up" } else { "down" },
                    info.mac[0],
                    info.mac[1],
                    info.mac[2],
                    info.mac[3],
                    info.mac[4],
                    info.mac[5]
                )
                .as_bytes(),
            );
            output(format!("inet {}\n", format_ipv4(info.ipv4)).as_bytes());
            output(format!("netmask {}\n", format_ipv4(info.netmask)).as_bytes());
            output(format!("gateway {}\n", format_ipv4(info.gateway)).as_bytes());
            output(
                format!("dns {}\n", format_ipv4(u32::from_be_bytes(info.dns_server))).as_bytes(),
            );
            output(format!("arp {} entries\n", info.arp_entries).as_bytes());
            output(
                format!(
                    "tx {} packets/{} bytes rx {} packets/{} bytes\n",
                    info.tx_packets, info.tx_bytes, info.rx_packets, info.rx_bytes
                )
                .as_bytes(),
            );
            Ok(0)
        }
        [command, ip, netmask, gateway] if command == "config" => {
            let config = libudin::NetConfig {
                ipv4: parse_ipv4(ip).ok_or("ip: invalid IPv4 address")?.to_u32(),
                netmask: parse_ipv4(netmask).ok_or("ip: invalid netmask")?.to_u32(),
                gateway: parse_ipv4(gateway).ok_or("ip: invalid gateway")?.to_u32(),
                dns_server: [10, 0, 2, 3],
            };
            libudin::net_config(&config).map_err(|error| {
                if error.0 == 19 {
                    "ip: network interface unavailable"
                } else {
                    "ip: invalid network configuration"
                }
            })?;
            output(b"network configuration updated\n");
            Ok(0)
        }
        [command, ip, netmask, gateway, dns] if command == "config" => {
            let config = libudin::NetConfig {
                ipv4: parse_ipv4(ip).ok_or("ip: invalid IPv4 address")?.to_u32(),
                netmask: parse_ipv4(netmask).ok_or("ip: invalid netmask")?.to_u32(),
                gateway: parse_ipv4(gateway).ok_or("ip: invalid gateway")?.to_u32(),
                dns_server: parse_ipv4(dns).ok_or("ip: invalid DNS server")?.0,
            };
            libudin::net_config(&config).map_err(|error| {
                if error.0 == 19 {
                    "ip: network interface unavailable"
                } else {
                    "ip: invalid network configuration"
                }
            })?;
            output(b"network configuration updated\n");
            Ok(0)
        }
        _ => Err("usage: ip addr | ip config <ipv4> <netmask> <gateway> [dns] | ip selftest"),
    }
}

fn network_selftest() -> Result<i32, &'static str> {
    for pointer in [0, 0xffff_8000_0000_0000] {
        // SAFETY: Invalid pointers are intentionally passed to verify EFAULT handling.
        let info = unsafe { libudin::syscall_raw(libudin::SYS_NET_INFO, [pointer, 0, 0, 0, 0, 0]) };
        if info != Err(Errno(14)) {
            return Err("ip selftest: SYS_NET_INFO did not reject invalid pointer");
        }

        // SAFETY: Invalid pointers are intentionally passed to verify EFAULT handling.
        let config =
            unsafe { libudin::syscall_raw(libudin::SYS_NET_CONFIG, [pointer, 0, 0, 0, 0, 0]) };
        if config != Err(Errno(14)) {
            return Err("ip selftest: SYS_NET_CONFIG did not reject invalid pointer");
        }
    }

    let invalid_config = libudin::NetConfig {
        ipv4: udin_net::Ipv4Addr([10, 0, 2, 15]).to_u32(),
        netmask: udin_net::Ipv4Addr([255, 0, 255, 0]).to_u32(),
        gateway: udin_net::Ipv4Addr([10, 0, 2, 2]).to_u32(),
        dns_server: [10, 0, 2, 3],
    };
    if libudin::net_config(&invalid_config) != Err(Errno(22)) {
        return Err("ip selftest: SYS_NET_CONFIG did not reject invalid netmask");
    }

    let fd = libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0)
        .map_err(|_| "ip selftest: could not create UDP socket")?;
    let mut byte = [0u8; 1];
    let checks = [
        // SAFETY: Null/kernel pointers are deliberately provided to exercise EFAULT guards.
        unsafe { libudin::syscall_raw(libudin::SYS_BIND, [fd, 0, 8, 0, 0, 0]) },
        // SAFETY: The payload is valid; the sockaddr pointer is intentionally null.
        unsafe {
            libudin::syscall_raw(libudin::SYS_SENDTO, [fd, byte.as_ptr() as u64, 1, 0, 0, 8])
        },
        // SAFETY: The receive target is intentionally null for a non-empty datagram.
        unsafe { libudin::syscall_raw(libudin::SYS_RECVFROM, [fd, 0, 1, 0, 0, 0]) },
        // SAFETY: The socket option pointer is intentionally a kernel address.
        unsafe {
            libudin::syscall_raw(
                libudin::SYS_SETSOCKOPT,
                [
                    fd,
                    libudin::SOL_SOCKET,
                    libudin::SO_RCVTIMEO,
                    0xffff_8000_0000_0000,
                    4,
                    0,
                ],
            )
        },
        // SAFETY: Hostname input is valid; DNS output pointer is intentionally invalid.
        unsafe {
            libudin::syscall_raw(
                libudin::SYS_DNS_RESOLVE,
                [
                    b"invalid.example".as_ptr() as u64,
                    15,
                    0xffff_8000_0000_0000,
                    0,
                    0,
                    0,
                ],
            )
        },
    ];
    if checks.into_iter().any(|result| result != Err(Errno(14))) {
        let _ = libudin::close(fd);
        return Err("ip selftest: a socket syscall did not reject an invalid pointer");
    }
    // SAFETY: The sockaddr value is valid, but the pointer itself is intentionally null.
    let connect_result = unsafe { libudin::syscall_raw(libudin::SYS_CONNECT, [fd, 0, 8, 0, 0, 0]) };
    if connect_result != Err(Errno(14)) {
        let _ = libudin::close(fd);
        return Err("ip selftest: SYS_CONNECT did not reject an invalid pointer");
    }
    let tcp_listener = libudin::socket(libudin::AF_INET, libudin::SOCK_STREAM, 0)
        .map_err(|_| "ip selftest: could not create TCP listener")?;
    let listener_address = libudin::sockaddr_ipv4([0; 4], 0);
    if libudin::bind(tcp_listener, &listener_address).is_err()
        || libudin::listen(tcp_listener, 1).is_err()
    {
        let _ = libudin::close(tcp_listener);
        let _ = libudin::close(fd);
        return Err("ip selftest: TCP listen setup failed");
    }
    // SAFETY: The accept length pointer intentionally points into kernel space.
    let accept_result = unsafe {
        libudin::syscall_raw(
            libudin::SYS_ACCEPT,
            [tcp_listener, 0, 0xffff_8000_0000_0000, 0, 0, 0],
        )
    };
    if accept_result != Err(Errno(14)) {
        let _ = libudin::close(tcp_listener);
        let _ = libudin::close(fd);
        return Err("ip selftest: SYS_ACCEPT did not reject an invalid pointer");
    }
    let accept_timeout = 25u32.to_ne_bytes();
    if libudin::setsockopt(
        tcp_listener,
        libudin::SOL_SOCKET,
        libudin::SO_RCVTIMEO,
        &accept_timeout,
    )
    .is_err()
        || libudin::accept(tcp_listener, None, None) != Err(Errno(110))
    {
        let _ = libudin::close(tcp_listener);
        let _ = libudin::close(fd);
        return Err("ip selftest: TCP accept timeout did not expire");
    }
    libudin::close(tcp_listener).map_err(|_| "ip selftest: TCP listener cleanup failed")?;
    let timeout_ms = 25u32.to_ne_bytes();
    if libudin::setsockopt(fd, libudin::SOL_SOCKET, libudin::SO_RCVTIMEO, &timeout_ms).is_err() {
        let _ = libudin::close(fd);
        return Err("ip selftest: could not configure receive timeout");
    }
    if libudin::recvfrom(fd, &mut byte, None, None) != Err(Errno(110)) {
        let _ = libudin::close(fd);
        return Err("ip selftest: SO_RCVTIMEO did not time out");
    }
    libudin::close(fd).map_err(|_| "ip selftest: socket cleanup failed")?;

    let mut descriptors = [0; 13];
    for index in 0..descriptors.len() {
        match libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0) {
            Ok(fd) => descriptors[index] = fd,
            Err(_) => {
                for descriptor in descriptors[..index].iter().copied() {
                    let _ = libudin::close(descriptor);
                }
                return Err("ip selftest: socket FD pool filled too early");
            }
        }
    }
    if !matches!(
        libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0),
        Err(Errno(23))
    ) {
        for descriptor in descriptors {
            let _ = libudin::close(descriptor);
        }
        return Err("ip selftest: process FD limit was not enforced");
    }
    for descriptor in descriptors {
        libudin::close(descriptor).map_err(|_| "ip selftest: socket FD cleanup failed")?;
    }
    for _ in 0..64 {
        let socket = libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0)
            .map_err(|_| "ip selftest: socket pool did not recover")?;
        libudin::close(socket).map_err(|_| "ip selftest: repeated socket cleanup failed")?;
    }
    let recovered = libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0)
        .map_err(|_| "ip selftest: socket FD did not recover after close")?;
    libudin::close(recovered).map_err(|_| "ip selftest: recovered socket close failed")?;
    output(b"network syscall negative tests passed\n");
    Ok(0)
}

fn ping_command(args: &[String]) -> Result<i32, &'static str> {
    let mut count = 4u32;
    let mut index = 0;
    if args.first().is_some_and(|argument| argument == "-c") {
        let Some(value) = args.get(1) else {
            return Err("ping: missing count");
        };
        count = value.trim().parse().map_err(|_| "ping: invalid count")?;
        if !(1..=100).contains(&count) {
            return Err("ping: count must be between 1 and 100");
        }
        index = 2;
    }
    if args.len() != index + 1 {
        return Err("usage: ping [-c count] <ipv4>");
    }
    let target = &args[index];
    let destination = parse_ipv4(target)
        .ok_or("ping: invalid IPv4 address")?
        .to_u32();
    let mut received = 0u32;
    for sequence in 1..=count {
        match libudin::icmp_ping(destination, sequence, 36, 1000) {
            Ok(rtt) => {
                received += 1;
                libudin::println!(
                    "64 bytes from {}: icmp_seq={} time={} ms",
                    target,
                    sequence,
                    rtt
                );
            }
            Err(error) => {
                libudin::println!(
                    "ping: {}: icmp_seq={} request failed (errno {})",
                    target,
                    sequence,
                    error.0
                );
            }
        }
    }
    let lost = count - received;
    let loss_percent = lost.saturating_mul(100) / count;
    libudin::println!(
        "--- {} ping statistics ---\n{} packets transmitted, {} received, {}% packet loss",
        target,
        count,
        received,
        loss_percent
    );
    Ok(i32::from(lost != 0))
}

fn dhcp_command(args: &[String]) -> Result<i32, &'static str> {
    if !args.is_empty() {
        return Err("usage: dhcp");
    }
    let mut info = libudin::NetInfo::default();
    libudin::net_info(&mut info).map_err(|_| "dhcp: network interface unavailable")?;
    if info.link_up == 0 {
        return Err("dhcp: network link is down");
    }
    let fd = libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0)
        .map_err(|_| "dhcp: could not create UDP socket")?;
    let result = (|| {
        let client = libudin::sockaddr_ipv4([0; 4], 68);
        libudin::bind(fd, &client).map_err(|_| "dhcp: could not bind UDP port 68")?;
        let timeout = 2_000u32.to_ne_bytes();
        libudin::setsockopt(fd, libudin::SOL_SOCKET, libudin::SO_RCVTIMEO, &timeout)
            .map_err(|_| "dhcp: could not set receive timeout")?;

        let transaction_id = (libudin::uptime_ms().unwrap_or(1) as u32)
            ^ u32::from_be_bytes(info.mac[..4].try_into().unwrap())
            ^ 0x5544_494e;
        let mut packet = [0; 576];
        let discover_length =
            udin_net::DhcpLease::build_discover(transaction_id, info.mac, &mut packet)
                .map_err(|_| "dhcp: could not build DHCPDISCOVER")?;
        let broadcast = libudin::sockaddr_ipv4([255; 4], 67);
        libudin::sendto(fd, &packet[..discover_length], &broadcast)
            .map_err(|_| "dhcp: DHCPDISCOVER transmission failed")?;
        let offer = receive_dhcp_response(fd, transaction_id, udin_net::DhcpMessageType::Offer)?;
        let server_id = offer
            .server_id
            .ok_or("dhcp: DHCPOFFER omitted server identifier")?;

        let request_length = udin_net::DhcpLease::build_request(
            transaction_id,
            info.mac,
            offer.offered_ip,
            server_id,
            &mut packet,
        )
        .map_err(|_| "dhcp: could not build DHCPREQUEST")?;
        libudin::sendto(fd, &packet[..request_length], &broadcast)
            .map_err(|_| "dhcp: DHCPREQUEST transmission failed")?;
        let lease = receive_dhcp_response(fd, transaction_id, udin_net::DhcpMessageType::Ack)?;
        let netmask = lease
            .subnet_mask
            .ok_or("dhcp: DHCPACK omitted subnet mask")?;
        let gateway = lease.gateway.ok_or("dhcp: DHCPACK omitted router")?;
        let dns_server = lease.dns_server.ok_or("dhcp: DHCPACK omitted DNS server")?;
        let config = libudin::NetConfig {
            ipv4: lease.offered_ip.to_u32(),
            netmask: netmask.to_u32(),
            gateway: gateway.to_u32(),
            dns_server: dns_server.0,
        };
        libudin::net_config(&config)
            .map_err(|_| "dhcp: kernel rejected the leased network config")?;
        libudin::println!(
            "DHCP lease: address {} netmask {} gateway {} dns {}",
            format_ipv4(lease.offered_ip.to_u32()),
            format_ipv4(netmask.to_u32()),
            format_ipv4(gateway.to_u32()),
            format_ipv4(u32::from_be_bytes(dns_server.0))
        );
        Ok(0)
    })();
    let close_result = libudin::close(fd);
    if close_result.is_err() && result.is_ok() {
        return Err("dhcp: failed to close UDP socket");
    }
    result
}

fn receive_dhcp_response(
    fd: u64,
    transaction_id: u32,
    expected_type: udin_net::DhcpMessageType,
) -> Result<udin_net::DhcpLease, &'static str> {
    for _ in 0..4 {
        let mut packet = [0; 576];
        let mut sender = libudin::SockAddrIn::default();
        let mut sender_length = core::mem::size_of::<libudin::SockAddrIn>() as u32;
        let length =
            libudin::recvfrom(fd, &mut packet, Some(&mut sender), Some(&mut sender_length))
                .map_err(|error| {
                    if error.0 == 110 {
                        "dhcp: timed out waiting for server response"
                    } else {
                        "dhcp: failed to receive server response"
                    }
                })?;
        if sender.port_be != libudin::htons(67) {
            continue;
        }
        let lease = udin_net::DhcpLease::parse(&packet[..length])
            .map_err(|_| "dhcp: malformed DHCP response")?;
        if lease.transaction_id == transaction_id && lease.message_type == Some(expected_type) {
            return Ok(lease);
        }
    }
    Err("dhcp: no matching server response")
}

fn nslookup_command(args: &[String]) -> Result<i32, &'static str> {
    if args.len() != 1 {
        return Err("usage: nslookup <hostname>");
    }
    let mut address = [0; 4];
    match libudin::dns_resolve(&args[0], &mut address) {
        Ok(()) => {
            output(
                format!(
                    "{} -> {}.{}.{}.{}\n",
                    args[0], address[0], address[1], address[2], address[3]
                )
                .as_bytes(),
            );
            Ok(0)
        }
        Err(error) => {
            libudin::println!("nslookup: {}: resolver failed (errno {})", args[0], error.0);
            Ok(1)
        }
    }
}

fn ntpdate_command(args: &[String]) -> Result<i32, &'static str> {
    if args.len() > 1 {
        return Err("usage: ntpdate [server[:port]]");
    }
    let (hostname, port) = match args.first() {
        Some(server) => parse_ntp_endpoint(server)?,
        None => ("pool.ntp.org", udin_net::SNTP_PORT),
    };
    let address = if let Some(address) = parse_ipv4(hostname) {
        address.0
    } else {
        let mut address = [0; 4];
        libudin::dns_resolve(hostname, &mut address).map_err(|error| {
            libudin::println!(
                "ntpdate: DNS lookup for {} failed (errno {})",
                hostname,
                error.0
            );
            "ntpdate: DNS lookup failed"
        })?;
        address
    };
    let destination = libudin::sockaddr_ipv4(address, port);

    let mut local_time = libudin::Timespec::default();
    if libudin::clock_gettime(libudin::CLOCK_REALTIME, &mut local_time).is_err() {
        libudin::clock_gettime(libudin::CLOCK_MONOTONIC, &mut local_time).map_err(|error| {
            libudin::println!("ntpdate: cannot read a local clock (errno {})", error.0);
            "ntpdate: local clock unavailable"
        })?;
    }
    let transmit_timestamp = udin_net::ntp_timestamp_from_unix(
        u64::try_from(local_time.tv_sec).map_err(|_| "ntpdate: invalid local time")?,
        u32::try_from(local_time.tv_nsec).map_err(|_| "ntpdate: invalid local time")?,
    )
    .map_err(|_| "ntpdate: invalid local time")?;
    let mut request = [0; udin_net::SNTP_PACKET_LEN];
    let request_length = udin_net::build_sntp_request(transmit_timestamp, &mut request)
        .map_err(|_| "ntpdate: could not build SNTP request")?;

    let descriptor =
        libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0).map_err(|error| {
            libudin::println!("ntpdate: socket creation failed (errno {})", error.0);
            "ntpdate: socket creation failed"
        })?;
    let result = (|| {
        let timeout = 3_000u32.to_ne_bytes();
        libudin::setsockopt(
            descriptor,
            libudin::SOL_SOCKET,
            libudin::SO_RCVTIMEO,
            &timeout,
        )
        .map_err(|error| {
            libudin::println!("ntpdate: timeout setup failed (errno {})", error.0);
            "ntpdate: timeout setup failed"
        })?;
        let sent = libudin::sendto(descriptor, &request[..request_length], &destination).map_err(
            |error| {
                libudin::println!("ntpdate: request send failed (errno {})", error.0);
                "ntpdate: request send failed"
            },
        )?;
        if sent != request_length {
            return Err("ntpdate: incomplete request send");
        }

        let mut response = [0; 512];
        let mut peer = libudin::SockAddrIn::default();
        let mut peer_length = core::mem::size_of::<libudin::SockAddrIn>() as u32;
        let received = libudin::recvfrom(
            descriptor,
            &mut response,
            Some(&mut peer),
            Some(&mut peer_length),
        )
        .map_err(|error| {
            libudin::println!("ntpdate: server response failed (errno {})", error.0);
            "ntpdate: server response failed"
        })?;
        if peer.address != destination.address || peer.port_be != destination.port_be {
            return Err("ntpdate: response came from an unexpected server");
        }
        let timestamp = udin_net::parse_sntp_response(&response[..received], transmit_timestamp)
            .map_err(|error| {
                libudin::println!("ntpdate: invalid SNTP response ({:?})", error);
                "ntpdate: invalid SNTP response"
            })?;
        let synchronized = libudin::Timespec {
            tv_sec: i64::try_from(timestamp.unix_seconds)
                .map_err(|_| "ntpdate: server time is out of range")?,
            tv_nsec: i64::from(timestamp.nanoseconds),
        };
        libudin::clock_settime(libudin::CLOCK_REALTIME, &synchronized).map_err(|error| {
            libudin::println!("ntpdate: clock update failed (errno {})", error.0);
            "ntpdate: clock update failed"
        })?;
        let mut actual = libudin::Timespec::default();
        libudin::clock_gettime(libudin::CLOCK_REALTIME, &mut actual).map_err(|error| {
            libudin::println!("ntpdate: clock readback failed (errno {})", error.0);
            "ntpdate: clock readback failed"
        })?;
        output(
            format!(
                "ntpdate: synchronized {} UTC via {}:{}\n",
                format_utc(actual.tv_sec),
                hostname,
                port
            )
            .as_bytes(),
        );
        Ok(0)
    })();
    let close_result = libudin::close(descriptor);
    if close_result.is_err() && result.is_ok() {
        return Err("ntpdate: socket close failed");
    }
    result
}

fn parse_ntp_endpoint(server: &str) -> Result<(&str, u16), &'static str> {
    if let Some((hostname, port)) = server.rsplit_once(':') {
        if hostname.is_empty() || port.is_empty() {
            return Err("ntpdate: invalid server endpoint");
        }
        let port = port
            .parse::<u16>()
            .map_err(|_| "ntpdate: invalid server port")?;
        if port == 0 {
            return Err("ntpdate: server port must be non-zero");
        }
        return Ok((hostname, port));
    }
    if server.is_empty() {
        return Err("ntpdate: server name cannot be empty");
    }
    Ok((server, udin_net::SNTP_PORT))
}

fn format_utc(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_in_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_in_day / 3_600;
    let minute = (seconds_in_day % 3_600) / 60;
    let second = seconds_in_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let adjusted_days = days_since_epoch + 719_468;
    let era = adjusted_days.div_euclid(146_097);
    let day_of_era = adjusted_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

fn clock_command(args: &[String]) -> Result<i32, &'static str> {
    if args.len() != 1 || args[0] != "selftest" {
        return Err("usage: udbox clock selftest");
    }

    let mut realtime = libudin::Timespec::default();
    let mut monotonic = libudin::Timespec::default();
    libudin::clock_gettime(libudin::CLOCK_REALTIME, &mut realtime).map_err(|error| {
        libudin::println!("clock selftest: CLOCK_REALTIME failed (errno {})", error.0);
        "clock selftest: realtime clock unavailable"
    })?;
    libudin::clock_gettime(libudin::CLOCK_MONOTONIC, &mut monotonic).map_err(|error| {
        libudin::println!("clock selftest: CLOCK_MONOTONIC failed (errno {})", error.0);
        "clock selftest: monotonic clock unavailable"
    })?;
    if realtime.tv_sec <= 0
        || !(0..1_000_000_000).contains(&realtime.tv_nsec)
        || monotonic.tv_sec < 0
        || !(0..1_000_000_000).contains(&monotonic.tv_nsec)
    {
        return Err("clock selftest: invalid timespec values");
    }
    if libudin::clock_settime(libudin::CLOCK_MONOTONIC, &realtime) != Err(Errno(22)) {
        return Err("clock selftest: monotonic clock was unexpectedly settable");
    }
    libudin::sleep_ms(20).map_err(|_| "clock selftest: sleep failed")?;
    let mut later_monotonic = libudin::Timespec::default();
    let mut later_realtime = libudin::Timespec::default();
    libudin::clock_gettime(libudin::CLOCK_MONOTONIC, &mut later_monotonic)
        .map_err(|_| "clock selftest: monotonic clock read failed")?;
    libudin::clock_gettime(libudin::CLOCK_REALTIME, &mut later_realtime)
        .map_err(|_| "clock selftest: realtime clock read failed")?;
    if (later_monotonic.tv_sec, later_monotonic.tv_nsec) <= (monotonic.tv_sec, monotonic.tv_nsec)
        || (later_realtime.tv_sec, later_realtime.tv_nsec) < (realtime.tv_sec, realtime.tv_nsec)
    {
        return Err("clock selftest: a clock did not advance monotonically");
    }

    for pointer in [0, 0xffff_8000_0000_0000] {
        // SAFETY: Invalid pointers deliberately test syscall range validation.
        let gettime = unsafe {
            libudin::syscall_raw(
                libudin::SYS_CLOCK_GETTIME,
                [libudin::CLOCK_REALTIME, pointer, 0, 0, 0, 0],
            )
        };
        // SAFETY: Invalid pointers deliberately test syscall range validation.
        let settime = unsafe {
            libudin::syscall_raw(
                libudin::SYS_CLOCK_SETTIME,
                [libudin::CLOCK_REALTIME, pointer, 0, 0, 0, 0],
            )
        };
        // SAFETY: Invalid pointers deliberately test syscall range validation.
        let random =
            unsafe { libudin::syscall_raw(libudin::SYS_GETRANDOM, [pointer, 8, 0, 0, 0, 0]) };
        if gettime != Err(Errno(14)) || settime != Err(Errno(14)) || random != Err(Errno(14)) {
            return Err("clock selftest: time/random syscalls accepted an invalid pointer");
        }
    }
    // SAFETY: Length and flags validation happens before the pointer is used.
    let too_large = unsafe {
        libudin::syscall_raw(
            libudin::SYS_GETRANDOM,
            [1, (libudin::GETRANDOM_MAX_BYTES + 1) as u64, 0, 0, 0, 0],
        )
    };
    if too_large != Err(Errno(22)) {
        return Err("clock selftest: SYS_GETRANDOM did not enforce its length bound");
    }

    let mut first_random = [0; 32];
    let mut second_random = [0; 32];
    if libudin::getrandom(&mut first_random, 1) != Err(Errno(22)) {
        return Err("clock selftest: SYS_GETRANDOM accepted unsupported flags");
    }
    if libudin::getrandom(&mut first_random, 0).map_err(|_| "clock selftest: getrandom failed")?
        != first_random.len()
        || libudin::getrandom(&mut second_random, 0)
            .map_err(|_| "clock selftest: getrandom failed")?
            != second_random.len()
        || first_random == second_random
    {
        return Err("clock selftest: random output was constant or incomplete");
    }
    output(b"wall-clock and entropy syscall tests passed\n");
    Ok(0)
}

fn nc_command(args: &[String]) -> Result<i32, &'static str> {
    let (udp, listen, endpoint) = match args {
        [flag, port] if flag == "-l" => (false, true, Some(("", port.as_str()))),
        [flag, listen_flag, port] if flag == "-u" && listen_flag == "-l" => {
            (true, true, Some(("", port.as_str())))
        }
        [flag, host, port] if flag == "-u" => (true, false, Some((host.as_str(), port.as_str()))),
        [host, port] => (false, false, Some((host.as_str(), port.as_str()))),
        _ => return Err("usage: nc [-u] [-l] <host> <port> | nc [-u] -l <port>"),
    };
    let (_, port_text) = endpoint.ok_or("usage: nc [-u] [-l] <host> <port>")?;
    let port = port_text.parse::<u16>().map_err(|_| "nc: invalid port")?;
    if port == 0 {
        return Err("nc: port must be non-zero");
    }
    if udp {
        nc_udp(listen, endpoint.map(|(host, _)| host), port)
    } else {
        nc_tcp(listen, endpoint.map(|(host, _)| host), port)
    }
}

fn nc_tcp(listen: bool, host: Option<&str>, port: u16) -> Result<i32, &'static str> {
    let fd = libudin::socket(libudin::AF_INET, libudin::SOCK_STREAM, 0).map_err(|error| {
        libudin::println!("nc: socket failed (errno {})", error.0);
        "nc: socket failed"
    })?;
    let timeout = 15_000u32.to_ne_bytes();
    let result = (|| {
        libudin::setsockopt(fd, libudin::SOL_SOCKET, libudin::SO_RCVTIMEO, &timeout).map_err(
            |error| {
                libudin::println!("nc: timeout setup failed (errno {})", error.0);
                "nc: timeout setup failed"
            },
        )?;
        let connection = if listen {
            let address = libudin::sockaddr_ipv4([0; 4], port);
            libudin::bind(fd, &address).map_err(|error| {
                libudin::println!("nc: bind failed (errno {})", error.0);
                "nc: bind failed"
            })?;
            libudin::listen(fd, 1).map_err(|error| {
                libudin::println!("nc: listen failed (errno {})", error.0);
                "nc: listen failed"
            })?;
            libudin::accept(fd, None, None).map_err(|error| {
                libudin::println!("nc: accept failed (errno {})", error.0);
                "nc: accept failed"
            })?
        } else {
            let address = nc_resolve(host.ok_or("nc: missing host")?, port)?;
            libudin::connect(fd, &address).map_err(|error| {
                libudin::println!("nc: connect failed (errno {})", error.0);
                "nc: connect failed"
            })?;
            fd
        };
        let mut buffer = [0; 1024];
        if listen {
            loop {
                let count = libudin::read(connection, &mut buffer).map_err(|error| {
                    libudin::println!("nc: receive failed (errno {})", error.0);
                    "nc: receive failed"
                })?;
                if count == 0 {
                    break;
                }
                output(&buffer[..count]);
                write_all(connection, &buffer[..count]).map_err(|error| {
                    libudin::println!("nc: echo failed (errno {})", error.0);
                    "nc: echo failed"
                })?;
            }
        } else {
            loop {
                let count = libudin::read(0, &mut buffer).map_err(|error| {
                    libudin::println!("nc: stdin read failed (errno {})", error.0);
                    "nc: stdin read failed"
                })?;
                if count == 0 {
                    break;
                }
                write_all(connection, &buffer[..count]).map_err(|error| {
                    libudin::println!("nc: send failed (errno {})", error.0);
                    "nc: send failed"
                })?;
            }
            libudin::shutdown(connection, libudin::SHUT_WR).map_err(|error| {
                libudin::println!("nc: write shutdown failed (errno {})", error.0);
                "nc: write shutdown failed"
            })?;
            loop {
                let count = libudin::read(connection, &mut buffer).map_err(|error| {
                    libudin::println!("nc: receive failed (errno {})", error.0);
                    "nc: receive failed"
                })?;
                if count == 0 {
                    break;
                }
                output(&buffer[..count]);
            }
        }
        if listen && connection != fd {
            libudin::close(connection).map_err(|_| "nc: accepted socket close failed")?;
        }
        Ok(0)
    })();
    let close_result = libudin::close(fd);
    if close_result.is_err() && result.is_ok() {
        return Err("nc: socket close failed");
    }
    result
}

fn nc_udp(listen: bool, host: Option<&str>, port: u16) -> Result<i32, &'static str> {
    let fd = libudin::socket(libudin::AF_INET, libudin::SOCK_DGRAM, 0).map_err(|error| {
        libudin::println!("nc: socket failed (errno {})", error.0);
        "nc: socket failed"
    })?;
    let timeout = 5_000u32.to_ne_bytes();
    let result = (|| {
        libudin::setsockopt(fd, libudin::SOL_SOCKET, libudin::SO_RCVTIMEO, &timeout).map_err(
            |error| {
                libudin::println!("nc: timeout setup failed (errno {})", error.0);
                "nc: timeout setup failed"
            },
        )?;
        let address = if listen {
            let address = libudin::sockaddr_ipv4([0; 4], port);
            libudin::bind(fd, &address).map_err(|error| {
                libudin::println!("nc: bind failed (errno {})", error.0);
                "nc: bind failed"
            })?;
            address
        } else {
            nc_resolve(host.ok_or("nc: missing host")?, port)?
        };
        if listen {
            let mut payload = [0; 1400];
            let mut peer = libudin::SockAddrIn::default();
            let mut peer_length = core::mem::size_of::<libudin::SockAddrIn>() as u32;
            let count =
                libudin::recvfrom(fd, &mut payload, Some(&mut peer), Some(&mut peer_length))
                    .map_err(|error| {
                        libudin::println!("nc: receive failed (errno {})", error.0);
                        "nc: receive failed"
                    })?;
            output(&payload[..count]);
            libudin::sendto(fd, &payload[..count], &peer).map_err(|error| {
                libudin::println!("nc: reply failed (errno {})", error.0);
                "nc: reply failed"
            })?;
        } else {
            let mut payload = [0; 1400];
            let mut length = 0;
            while length < payload.len() {
                let count = libudin::read(0, &mut payload[length..]).map_err(|error| {
                    libudin::println!("nc: stdin read failed (errno {})", error.0);
                    "nc: stdin read failed"
                })?;
                if count == 0 {
                    break;
                }
                length += count;
            }
            libudin::sendto(fd, &payload[..length], &address).map_err(|error| {
                libudin::println!("nc: send failed (errno {})", error.0);
                "nc: send failed"
            })?;
            let mut response = [0; 1400];
            let count = libudin::recvfrom(fd, &mut response, None, None).map_err(|error| {
                libudin::println!("nc: receive failed (errno {})", error.0);
                "nc: receive failed"
            })?;
            output(&response[..count]);
        }
        Ok(0)
    })();
    let close_result = libudin::close(fd);
    if close_result.is_err() && result.is_ok() {
        return Err("nc: socket close failed");
    }
    result
}

fn nc_resolve(host: &str, port: u16) -> Result<libudin::SockAddrIn, &'static str> {
    if let Some(address) = parse_ipv4(host) {
        return Ok(libudin::sockaddr_ipv4(address.0, port));
    }
    let mut address = [0; 4];
    libudin::dns_resolve(host, &mut address).map_err(|error| {
        libudin::println!("nc: DNS lookup failed (errno {})", error.0);
        "nc: DNS lookup failed"
    })?;
    Ok(libudin::sockaddr_ipv4(address, port))
}

fn parse_ipv4(value: &str) -> Option<udin_net::Ipv4Addr> {
    udin_net::Ipv4Addr::parse(value)
}

fn format_ipv4(value: u32) -> String {
    let [a, b, c, d] = udin_net::Ipv4Addr::from_u32(value).0;
    format!("{a}.{b}.{c}.{d}")
}

fn list_directory(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    let mut long = false;
    let mut all = false;
    let mut selected = None;
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            for flag in argument[1..].chars() {
                match flag {
                    'l' => long = true,
                    'a' => all = true,
                    _ => return Err("ls: invalid option"),
                }
            }
        } else {
            selected = Some(argument.as_str());
        }
    }
    let directory = path::resolve_path(path::cwd(environment), selected.unwrap_or("."))
        .map_err(|_| "ls: invalid directory path")?;
    let fd = match libudin::open(&directory, libudin::O_RDONLY, 0) {
        Ok(fd) => fd,
        Err(error) => {
            libudin::println!(
                "ls: {}: cannot open directory (errno {})",
                directory,
                error.0
            );
            return Ok(1);
        }
    };
    let result = list_records(fd, all, long);
    let close_result = libudin::close(fd);
    result?;
    close_result.map_err(|_| "ls: close failed")?;
    Ok(0)
}

fn list_records(fd: u64, all: bool, long: bool) -> Result<(), &'static str> {
    let mut records = [0; 68 * 16];
    loop {
        let count = libudin::readdir(fd, &mut records).map_err(|_| "ls: readdir failed")?;
        if count == 0 {
            return Ok(());
        }
        if count % 68 != 0 {
            return Err("ls: malformed directory entry");
        }
        for record in records[..count].chunks_exact(68) {
            let name_length = record[0] as usize;
            if name_length > 58 {
                return Err("ls: malformed entry name");
            }
            let name = core::str::from_utf8(&record[10..10 + name_length])
                .map_err(|_| "ls: entry name is not UTF-8")?;
            if !all && name.starts_with('.') {
                continue;
            }
            let size = u64::from_le_bytes(record[2..10].try_into().unwrap());
            let kind = match record[1] {
                1 => "FILE",
                2 => "DIR ",
                3 => "CHAR",
                _ => "????",
            };
            if long {
                output(format!("{kind} {size:>8} {name}\n").as_bytes());
            } else {
                output(format!("{name}\n").as_bytes());
            }
        }
    }
}

fn cat(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    if args.is_empty() {
        return copy_stream(0, 1);
    }
    for name in args {
        if name == "-" {
            copy_stream(0, 1)?;
        } else {
            let resolved = resolve(environment, name)?;
            let fd = match libudin::open(&resolved, libudin::O_RDONLY, 0) {
                Ok(fd) => fd,
                Err(error) => {
                    libudin::println!(
                        "cat: {}: cannot open input file (errno {})",
                        resolved,
                        error.0
                    );
                    return Ok(1);
                }
            };
            let result = copy_stream(fd, 1);
            let close = libudin::close(fd);
            result?;
            close.map_err(|_| "cat: close failed")?;
        }
    }
    Ok(0)
}

fn copy_stream(source: u64, destination: u64) -> Result<i32, &'static str> {
    let mut buffer = [0; 4096];
    loop {
        let count = libudin::read(source, &mut buffer).map_err(|_| "read failed")?;
        if count == 0 {
            return Ok(0);
        }
        write_all(destination, &buffer[..count]).map_err(|_| "write failed")?;
    }
}

fn mutate_paths(
    args: &[String],
    environment: &Environment,
    operation: fn(&str) -> libudin::SysResult<()>,
    name: &str,
) -> Result<i32, &'static str> {
    if args.is_empty() {
        return Err("utility: missing operand");
    }
    let mut status = 0;
    for argument in args {
        let resolved = resolve(environment, argument)?;
        if operation(&resolved).is_err() {
            libudin::println!("{}: {}: operation failed", name, argument);
            status = 1;
        }
    }
    Ok(status)
}

fn copy_file(
    args: &[String],
    environment: &Environment,
    remove_source: bool,
) -> Result<i32, &'static str> {
    if args.len() != 2 {
        return Err("cp/mv: expected source and destination");
    }
    let source = resolve(environment, &args[0])?;
    let destination = resolve(environment, &args[1])?;
    if source == destination {
        return Err("cp/mv: source and destination are the same path");
    }
    let input =
        libudin::open(&source, libudin::O_RDONLY, 0).map_err(|_| "cp/mv: open source failed")?;
    let output_fd = match libudin::open(
        &destination,
        libudin::O_WRONLY | libudin::O_CREAT | libudin::O_TRUNC,
        0o644,
    ) {
        Ok(fd) => fd,
        Err(_) => {
            let _ = libudin::close(input);
            return Err("cp/mv: open destination failed");
        }
    };
    let result = copy_stream(input, output_fd);
    let input_close = libudin::close(input);
    let output_close = libudin::close(output_fd);
    result?;
    input_close.map_err(|_| "cp/mv: close source failed")?;
    output_close.map_err(|_| "cp/mv: close destination failed")?;
    if remove_source {
        libudin::unlink(&source).map_err(|_| "mv: could not unlink source")?;
    }
    Ok(0)
}

fn touch(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    if args.is_empty() {
        return Err("touch: missing operand");
    }
    let mut status = 0;
    for name in args {
        let resolved = resolve(environment, name)?;
        let mut info = libudin::UdinStat::default();
        if libudin::stat(&resolved, &mut info).is_ok() {
            if info.file_type != libudin::FILE_TYPE_REGULAR {
                libudin::println!("touch: {}: not a regular file", name);
                status = 1;
            }
            continue;
        }
        match libudin::open(&resolved, libudin::O_CREAT | libudin::O_WRONLY, 0o644) {
            Ok(fd) => {
                if libudin::close(fd).is_err() {
                    status = 1;
                }
            }
            Err(_) => {
                libudin::println!("touch: {}: cannot create file", name);
                status = 1;
            }
        }
    }
    Ok(status)
}

fn show_stat(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    if args.is_empty() {
        return Err("stat: missing operand");
    }
    let mut status = 0;
    for name in args {
        let resolved = resolve(environment, name)?;
        let mut info = libudin::UdinStat::default();
        if libudin::stat(&resolved, &mut info).is_err() {
            libudin::println!("stat: {}: not found", name);
            status = 1;
            continue;
        }
        let kind = match info.file_type {
            libudin::FILE_TYPE_DIRECTORY => "directory",
            libudin::FILE_TYPE_REGULAR => "file",
            libudin::FILE_TYPE_CHARACTER => "character",
            _ => "unknown",
        };
        let blocks = info.size.saturating_add(511) / 512;
        output(
            format!(
                "{}: inode={} type={} size={} blocks={}\n",
                name, info.inode, kind, info.size, blocks
            )
            .as_bytes(),
        );
    }
    Ok(status)
}

fn grep(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    if args.is_empty() {
        return Err("grep: missing pattern");
    }
    let pattern = args[0].as_bytes();
    let inputs = if args.len() == 1 { &[][..] } else { &args[1..] };
    let mut found = false;
    if inputs.is_empty() {
        let data = read_all(0)?;
        found = emit_matching_lines(&data, pattern);
    } else {
        for name in inputs {
            let resolved = resolve(environment, name)?;
            let fd =
                libudin::open(&resolved, libudin::O_RDONLY, 0).map_err(|_| "grep: open failed")?;
            let data = read_all(fd);
            let close = libudin::close(fd);
            let data = data?;
            close.map_err(|_| "grep: close failed")?;
            found |= emit_matching_lines(&data, pattern);
        }
    }
    Ok(if found { 0 } else { 1 })
}

fn emit_matching_lines(data: &[u8], pattern: &[u8]) -> bool {
    let mut found = false;
    let mut start = 0;
    for (index, byte) in data.iter().enumerate() {
        if *byte == b'\n' {
            let line = &data[start..=index];
            if contains(line, pattern) {
                output(line);
                found = true;
            }
            start = index + 1;
        }
    }
    if start < data.len() && contains(&data[start..], pattern) {
        output(&data[start..]);
        found = true;
    }
    found
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn word_count(args: &[String], environment: &Environment) -> Result<i32, &'static str> {
    let mut count_lines = false;
    let mut count_words = false;
    let mut count_bytes = false;
    let mut files = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for flag in arg[1..].chars() {
                match flag {
                    'l' => count_lines = true,
                    'w' => count_words = true,
                    'c' => count_bytes = true,
                    _ => return Err("wc: invalid option"),
                }
            }
        } else {
            files.push(arg);
        }
    }
    if !count_lines && !count_words && !count_bytes {
        count_lines = true;
        count_words = true;
        count_bytes = true;
    }
    let mut total = [0u64; 3];
    if files.is_empty() {
        let data = read_all(0)?;
        total = count_data(&data);
        print_counts(total, count_lines, count_words, count_bytes, None);
    } else {
        for file in &files {
            let resolved = resolve(environment, file)?;
            let fd =
                libudin::open(&resolved, libudin::O_RDONLY, 0).map_err(|_| "wc: open failed")?;
            let data = read_all(fd);
            let close = libudin::close(fd);
            let data = data?;
            close.map_err(|_| "wc: close failed")?;
            let counts = count_data(&data);
            for index in 0..3 {
                total[index] += counts[index];
            }
            print_counts(counts, count_lines, count_words, count_bytes, Some(file));
        }
        if files.len() > 1 {
            print_counts(total, count_lines, count_words, count_bytes, Some("total"));
        }
    }
    Ok(0)
}

fn count_data(data: &[u8]) -> [u64; 3] {
    let mut words = 0;
    let mut in_word = false;
    for byte in data {
        if byte.is_ascii_whitespace() {
            in_word = false;
        } else if !in_word {
            words += 1;
            in_word = true;
        }
    }
    [
        data.iter().filter(|byte| **byte == b'\n').count() as u64,
        words,
        data.len() as u64,
    ]
}

fn print_counts(counts: [u64; 3], lines: bool, words: bool, bytes: bool, name: Option<&str>) {
    if lines {
        output(format!("{:>8} ", counts[0]).as_bytes());
    }
    if words {
        output(format!("{:>8} ", counts[1]).as_bytes());
    }
    if bytes {
        output(format!("{:>8} ", counts[2]).as_bytes());
    }
    if let Some(name) = name {
        output(name.as_bytes());
    }
    output(b"\n");
}

fn read_all(fd: u64) -> Result<Vec<u8>, &'static str> {
    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = libudin::read(fd, &mut buffer).map_err(|_| "read failed")?;
        if count == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&buffer[..count]);
    }
}

fn resolve(environment: &Environment, value: &str) -> Result<String, &'static str> {
    path::resolve_path(path::cwd(environment), value).map_err(|_| "invalid path")
}

fn write_all(fd: u64, bytes: &[u8]) -> Result<(), libudin::Errno> {
    let mut written = 0;
    while written < bytes.len() {
        let count = libudin::write(fd, &bytes[written..])?;
        if count == 0 {
            return Err(libudin::Errno(5));
        }
        written += count;
    }
    Ok(())
}

fn output(bytes: &[u8]) {
    let _ = write_all(1, bytes);
}

fn report(message: &str) -> i32 {
    let _ = write_all(2, message.as_bytes());
    let _ = write_all(2, b"\n");
    1
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    libudin::println!("udbox: panic");
    libudin::exit(127)
}
