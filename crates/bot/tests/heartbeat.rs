//! Heartbeat Uptime Kuma (#40) : rien tant que la passerelle n'est pas prête, un push par période ensuite,
//! un échec n'arrête pas la boucle. Faux serveur HTTP local (std) qui compte les requêtes.

use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use splat_bot::heartbeat;

/// Répond `status` à chaque requête ; renvoie l'URL et le compteur de requêtes.
fn fake_kuma(status: &'static str) -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api/push/test-token?status=up", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    });
    (url, hits)
}

const PERIOD: Duration = Duration::from_millis(50);

#[tokio::test]
async fn n_emet_que_si_la_passerelle_est_prete() {
    let (url, hits) = fake_kuma("200 OK");
    let ready = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let flag = ready.clone();
    let task = tokio::spawn(heartbeat::run(url, PERIOD, move || std::future::ready(flag.load(Ordering::SeqCst)), stop_rx));

    tokio::time::sleep(PERIOD * 6).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0, "aucun push avant le ready");

    ready.store(true, Ordering::SeqCst);
    tokio::time::sleep(PERIOD * 6).await;
    let sent = hits.load(Ordering::SeqCst);
    assert!(sent >= 2, "un push par période une fois prêt ({sent})");

    // Passerelle perdue : plus rien, à un push près encore en vol au moment de la bascule.
    ready.store(false, Ordering::SeqCst);
    let before = hits.load(Ordering::SeqCst);
    tokio::time::sleep(PERIOD * 6).await;
    let after = hits.load(Ordering::SeqCst);
    assert!(after <= before + 1, "plus de push après la perte de la passerelle ({before} -> {after})");

    stop_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task).await.unwrap().unwrap();
}

#[tokio::test]
async fn un_echec_n_arrete_pas_la_boucle() {
    let (url, hits) = fake_kuma("500 Internal Server Error");
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(heartbeat::run(url, PERIOD, || std::future::ready(true), stop_rx));
    tokio::time::sleep(PERIOD * 6).await;
    assert!(hits.load(Ordering::SeqCst) >= 2, "réessaie à chaque période malgré les 500");
    assert!(!task.is_finished());
    stop_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task).await.unwrap().unwrap();
}
