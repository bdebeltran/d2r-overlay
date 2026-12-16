use serde_json::json;
use stata_client::{
    Config, DraftSubmission, Economy, Item, Line, LineBox, Listing, encode_crop, submit_draft_once,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn fixture() -> Listing {
    Listing::new(
        Item {
            overlay_version: "fixture".into(),
            parse: json!({"name": "Fixture", "quality": "unique"}),
            lines: vec![Line {
                raw: "FIXTURE".into(),
                color: "Gold".into(),
                bounds: LineBox {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 2,
                },
            }],
            look: None,
            look_score: None,
            economy: Economy {
                mode: "softcore".into(),
                ladder: false,
                game: "rotw".into(),
            },
            capture: None,
        },
        encode_crop(&[255; 16], 2, 2).unwrap(),
    )
}

async fn send_to_fixture(
    listing: &Listing,
    status: Option<&'static str>,
    reply: &'static str,
) -> DraftSubmission {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let key = listing.key.clone();
    let crop = listing.crop.clone();

    let receive = std::thread::spawn(move || {
        let (socket, _) = server.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            headers.push(line);
        }
        assert_eq!(headers[0], "POST /api/v1/items HTTP/1.1\r\n");
        assert!(headers.iter().any(|line| {
            line.to_lowercase()
                .starts_with("authorization: bearer fixture")
        }));
        assert!(headers.iter().any(|line| {
            line.to_lowercase()
                .starts_with(&format!("idempotency-key: {key}"))
        }));
        let length = headers
            .iter()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")?
                    .trim()
                    .parse::<usize>()
                    .ok()
            })
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"item\"") && text.contains("\"name\":\"Fixture\""));
        assert!(text.contains("filename=\"crop.webp\"") && text.contains("image/webp"));
        assert!(body.windows(crop.len()).any(|part| part == crop));
        if let Some(status) = status {
            write!(reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            ).unwrap();
        }
    });
    let result = submit_draft_once(
        &Config {
            url,
            token: "fixture".into(),
        },
        listing,
    )
    .await
    .unwrap();
    receive.join().unwrap();
    result
}

#[tokio::test]
async fn draft_post_sends_the_crop_and_preserves_a_same_site_confirmation() {
    let listing = fixture();
    let reply = send_to_fixture(
        &listing,
        Some("201 Created"),
        r#"{"id":"fixture","url":"/confirm/fixture"}"#,
    )
    .await;
    let DraftSubmission::Accepted {
        id,
        confirm_url: Some(url),
    } = reply
    else {
        panic!("unexpected result: {reply:?}");
    };
    assert_eq!(id, "fixture");
    assert!(url.ends_with("/confirm/fixture"));

    let reply = send_to_fixture(
        &listing,
        Some("201 Created"),
        r#"{"id":"fixture","url":"https://other.example/confirm"}"#,
    )
    .await;
    assert_eq!(
        reply,
        DraftSubmission::Accepted {
            id: "fixture".into(),
            confirm_url: None
        }
    );
}

#[tokio::test]
async fn ambiguous_draft_delivery_remains_uncertain() {
    let listing = fixture();
    assert_eq!(
        send_to_fixture(&listing, None, "").await,
        DraftSubmission::Uncertain
    );
    assert_eq!(
        send_to_fixture(&listing, Some("201 Created"), "{}").await,
        DraftSubmission::Uncertain
    );
}
