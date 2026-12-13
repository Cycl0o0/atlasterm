// SPDX-License-Identifier: AGPL-3.0-only
//! Geolocation providers end to end: an NMEA receiver on a real (pseudo)
//! serial port, and the location service with the manual provider.

use atlasterm::config::GeolocationConfig;
use atlasterm::geolocation::{LocationEvent, LocationService, PositionSource, ProviderChoice, ProviderKind, Sink};
use atlasterm::utils::LatLon;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn collector() -> (Sink, Arc<Mutex<Vec<LocationEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    (Arc::new(move |ev| e.lock().unwrap().push(ev)), events)
}

// macOS pseudo-terminals reject the baud-rate ioctl that real serial
// adapters accept, so this end-to-end test runs on Linux.
#[cfg(target_os = "linux")]
#[test]
fn nmea_receiver_on_a_serial_port() {
    use atlasterm::geolocation::{FixQuality, nmea};
    use serialport::SerialPort;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (mut master, slave) = serialport::TTYPort::pair().expect("pseudo-terminal pair");
    let device = slave.name().expect("slave device name");
    let (sink, events) = collector();
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (stop, device) = (stop.clone(), device.clone());
        std::thread::spawn(move || nmea::run_serial(device, 9600, sink, stop))
    };
    // A corrupted sentence first: it must be rejected, not crash the reader.
    let lines = [
        "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*48\r\n",
        "$GPGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1*39\r\n",
        "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n",
        "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n",
    ];
    std::thread::sleep(Duration::from_millis(500));
    for line in lines {
        master.write_all(line.as_bytes()).unwrap();
    }
    master.flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let fix = loop {
        let found = events.lock().unwrap().iter().rev().find_map(|e| match e {
            LocationEvent::Fix(f) if f.satellites.is_some() => Some(f.clone()),
            _ => None,
        });
        if let Some(f) = found {
            break f;
        }
        assert!(std::time::Instant::now() < deadline, "no fix: {:?}", events.lock().unwrap());
        std::thread::sleep(Duration::from_millis(50));
    };
    stop.store(true, Ordering::Relaxed);
    drop(master);
    reader.join().unwrap();
    assert_eq!(fix.provider, ProviderKind::Nmea);
    assert_eq!(fix.quality, Some(FixQuality::Fix3d));
    assert_eq!(fix.source, PositionSource::Satellite);
    assert!((fix.position.lat - 48.1173).abs() < 1e-4);
    assert!((fix.position.lon - 11.516_67).abs() < 1e-4);
    assert_eq!(fix.satellites, Some(8));
    assert_eq!(fix.hdop, Some(0.9));
    assert_eq!(fix.course_deg, Some(84.4));
    // The HDOP-based accuracy is marked as an estimate.
    assert!(fix.accuracy_estimated);
}

#[cfg(unix)]
#[test]
fn missing_serial_device_is_reported() {
    use atlasterm::geolocation::{ProviderStatus, nmea};
    use std::sync::atomic::{AtomicBool, Ordering};

    let (sink, events) = collector();
    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let stop = stop.clone();
        std::thread::spawn(move || nmea::run_serial("/dev/atlasterm-no-such-device".into(), 4800, sink, stop))
    };
    std::thread::sleep(Duration::from_millis(400));
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
    let events = events.lock().unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        LocationEvent::Status { provider: ProviderKind::Nmea, status: ProviderStatus::Failed(m) } if m.contains("cannot open")
    )));
}

#[tokio::test]
async fn location_service_with_manual_provider() {
    let (sink, events) = collector();
    let config = GeolocationConfig {
        manual_location: Some(LatLon { lat: 44.8378, lon: -0.5792 }),
        ..GeolocationConfig::default()
    };
    let service = LocationService::start(ProviderChoice::Manual, config, Duration::from_secs(1), sink);
    tokio::time::sleep(Duration::from_millis(100)).await;
    service.stop();
    let events = events.lock().unwrap();
    assert!(matches!(&events[0], LocationEvent::Fix(f) if f.source == PositionSource::Manual));
}

#[tokio::test]
async fn gpsd_provider_through_the_service() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 128];
        let _ = socket.read(&mut buf).await.unwrap();
        let tpv = r#"{"class":"TPV","mode":3,"lat":-33.8688,"lon":151.2093,"altMSL":20.0,"eph":3.5,"speed":0.0}"#;
        socket.write_all(format!("{tpv}\n").as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let (sink, events) = collector();
    let config = GeolocationConfig { gpsd_port: port, ..GeolocationConfig::default() };
    let service = LocationService::start(ProviderChoice::Gpsd, config, Duration::from_secs(1), sink);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if events.lock().unwrap().iter().any(|e| matches!(e, LocationEvent::Fix(_))) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no gpsd fix");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    service.stop();
    let events = events.lock().unwrap();
    let fix = events.iter().find_map(|e| if let LocationEvent::Fix(f) = e { Some(f.clone()) } else { None }).unwrap();
    assert_eq!(fix.provider, ProviderKind::Gpsd);
    assert_eq!(fix.accuracy_m, Some(3.5));
    assert_eq!(fix.altitude_m, Some(20.0));
}
