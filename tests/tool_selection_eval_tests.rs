use std::collections::HashSet;

use serde::Deserialize;
use whatsapp_mcp_rs::mcp::server::WhatsAppMcpServer;
use whatsapp_mcp_rs::mcp::server::discovery::{TOOL_CATALOG, discover_matching_tools};

#[derive(Debug, Deserialize)]
struct EvalCase {
    id: usize,
    lang: String,
    query: String,
    expected: String,
}

#[test]
fn catalog_matches_all_registered_mcp_tools_one_to_one() {
    let registered: HashSet<String> = WhatsAppMcpServer::list_registered_tools()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    let catalog: HashSet<String> = TOOL_CATALOG.iter().map(|e| e.name.to_string()).collect();

    assert_eq!(
        catalog, registered,
        "TOOL_CATALOG must stay in exact 1:1 parity with registered MCP tools"
    );
}

#[test]
fn bilingual_tool_selection_eval_meets_elite_precision_thresholds() {
    let raw = include_str!("../evals/tool_selection_eval.json");
    let cases: Vec<EvalCase> = serde_json::from_str(raw).expect("valid eval json");
    assert!(
        cases.len() >= 50,
        "eval suite must contain at least 50 labeled cases"
    );

    let all_active: HashSet<String> = TOOL_CATALOG.iter().map(|e| e.name.to_string()).collect();
    let mut top1_hits = 0usize;
    let mut top3_hits = 0usize;
    let mut misses = Vec::new();

    for case in &cases {
        let resp = discover_matching_tools(&case.query, None, &all_active, true, 3);
        let names: Vec<&str> = resp.matches.iter().map(|m| m.name.as_str()).collect();
        if names.first() == Some(&case.expected.as_str()) {
            top1_hits += 1;
            top3_hits += 1;
        } else if names.contains(&case.expected.as_str()) {
            top3_hits += 1;
        } else {
            misses.push(format!(
                "#{} [{}] '{}' -> expected '{}', got {:?}",
                case.id, case.lang, case.query, case.expected, names
            ));
        }
    }

    let top1_rate = top1_hits as f64 / cases.len() as f64;
    let top3_rate = top3_hits as f64 / cases.len() as f64;

    assert!(
        top3_rate >= 0.96,
        "Top-3 recall {:.1}% < 96.0%; misses: {:#?}",
        top3_rate * 100.0,
        misses
    );
    assert!(
        top1_rate >= 0.85,
        "Top-1 accuracy {:.1}% < 85.0%; top1={top1_hits}/{}",
        top1_rate * 100.0,
        cases.len()
    );
}
