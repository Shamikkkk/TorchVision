mod bench;
mod board;
mod movegen;
mod nnue;
mod search;

use board::Board;
use nnue::Network;
use search::{best_move, best_move_nodes, parse_uci_move, set_tune_param, set_iid_enable};
use std::io::{self, BufRead, Write};
use std::path::Path;

struct Engine {
    position: Board,
    network: Option<Network>,
    num_threads: usize,
}

impl Engine {
    fn new(no_nnue: bool) -> Self {
        let network = if no_nnue {
            eprintln!("NNUE disabled (--no-nnue), using PST + Tal");
            None
        } else {
            let net = match Self::try_load_nnue() {
                Ok(net) => net,
                Err(err) => {
                    eprintln!("FATAL: NNUE rejected: {}", err);
                    std::process::exit(2);
                }
            };
            match &net {
                Some(_) => eprintln!("NNUE loaded"),
                None => eprintln!("NNUE not found, using PST"),
            }
            net
        };
        Engine {
            position: Board::startpos(),
            network,
            num_threads: 1,
        }
    }

    fn try_load_nnue() -> Result<Option<Network>, String> {
        // Look for pyro.nnue next to the executable
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let path = dir.join("pyro.nnue");
                if path.is_file() {
                    let path_str = path
                        .to_str()
                        .ok_or_else(|| format!("non-UTF8 NNUE path: {}", path.display()))?;
                    return Network::from_file(path_str)
                        .map(Some)
                        .map_err(|e| format!("{}: {}", path.display(), e));
                }
            }
        }
        // Also try current working directory
        let cwd_net = Path::new("pyro.nnue");
        if cwd_net.is_file() {
            return Network::from_file("pyro.nnue")
                .map(Some)
                .map_err(|e| format!("{}: {}", cwd_net.display(), e));
        }
        Ok(None)
    }
}

fn main() {
    let no_nnue = std::env::args().any(|a| a == "--no-nnue");
    let mut engine = Engine::new(no_nnue);

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }

        match tokens[0] {
            "uci" => {
                println!("id name Pyro 0.1");
                println!("id author Shamik");
                println!("option name Threads type spin default 1 min 1 max 128");
                println!("option name TAL_AGGRESSION type spin default 25 min 10 max 50");
                println!("option name FUTILITY_MARGIN_D1 type spin default 100 min 30 max 250");
                println!("option name FUTILITY_MARGIN_D2 type spin default 300 min 100 max 600");
                println!("option name ASPIRATION_DELTA type spin default 50 min 15 max 150");
                println!("option name NMP_REDUCTION type spin default 2 min 1 max 4");
                println!("option name LMR_MOVE_INDEX type spin default 3 min 1 max 8");
                println!("option name SE_BETA_MARGIN type spin default 50 min 20 max 100");
                println!("option name QUEEN_ATTACK_WT type spin default 40 min 15 max 80");
                println!("option name CASTLING_BONUS type spin default 80 min 20 max 200");
                println!("option name EARLY_QUEEN_PENALTY type spin default 60 min 15 max 120");
                println!("option name IID_ENABLE type check default false");
                println!("option name DYNAMIC_BONUS type spin default 0 min 0 max 60");
                println!("option name COMP_BONUS type spin default 0 min 0 max 200");
                println!("uciok");
                io::stdout().flush().ok();
            }
            "isready" => {
                println!("readyok");
                io::stdout().flush().ok();
            }
            "ucinewgame" => {
                engine.position = Board::startpos();
            }
            "position" => {
                engine.position = handle_position(&tokens);
            }
            "go" => {
                let Ok(searchmoves) = parse_searchmoves(&engine.position, &tokens) else {
                    // An invalid restriction must never become an unrestricted search.
                    println!("bestmove (none)");
                    io::stdout().flush().ok();
                    continue;
                };
                let fallback = searchmoves.as_ref().and_then(|moves| moves.first().cloned());
                let white_to_move = engine.position.side_to_move; // true = white
                let duration = parse_go_deadline(&tokens, white_to_move);
                let node_limit = if duration.is_none() {
                    parse_go_nodes(&tokens)
                } else {
                    None
                };
                let fixed_depth = if duration.is_none() && node_limit.is_none() {
                    Some(parse_go_depth(&tokens))
                } else {
                    None
                };
                let started = std::time::Instant::now();

                let result =
                    if let Some(duration) = duration {
                        // Time-based: unlimited nodes, hard deadline.
                        // `started` is the same clock read that historically
                        // established the deadline, so instrumentation adds no
                        // extra pre-search timer call on the timed path.
                        let deadline = started + duration;
                        best_move_nodes(
                            &engine.position, u64::MAX, Some(deadline),
                            engine.network.as_ref(), engine.num_threads,
                            searchmoves,
                        )
                    } else if let Some(node_limit) = node_limit {
                        // Node-limited (existing behaviour).
                        best_move_nodes(
                            &engine.position, node_limit, None,
                            engine.network.as_ref(), engine.num_threads,
                            searchmoves,
                        )
                    } else if let Some(moves) = searchmoves {
                        let depth = fixed_depth.expect("fixed-depth go must have a depth");
                        if depth == 0 {
                            None
                        } else {
                            search::best_move_from_root(
                                &engine.position, depth, engine.network.as_ref(), moves,
                            )
                        }
                    } else {
                        // Fixed depth (existing behaviour).
                        best_move(
                            &engine.position,
                            fixed_depth.expect("fixed-depth go must have a depth"),
                            engine.network.as_ref(),
                        )
                    };
                let time_ms = started.elapsed().as_millis();

                if let Some(outcome) = result {
                    let nps = bench::nodes_per_second(outcome.nodes, time_ms);
                    println!(
                        "info depth {} score cp {} nodes {} time {} nps {}",
                        outcome.depth, outcome.score, outcome.nodes, time_ms, nps
                    );
                    println!("bestmove {}", outcome.best_move.to_uci());
                } else if let Some(mv) = fallback {
                    // No completed restricted iteration: do not report a score.
                    println!("bestmove {}", mv.to_uci());
                } else {
                    println!("bestmove (none)");
                }
                io::stdout().flush().ok();
            }
            "bench" => {
                match bench::run(engine.network.as_ref()) {
                    Ok(report) => {
                        println!(
                            "info string bench start version {} mode {} threads 1 positions {} depth {}",
                            bench::BENCH_VERSION,
                            report.mode,
                            report.positions.len(),
                            bench::BENCH_DEPTH,
                        );
                        for position in &report.positions {
                            println!(
                                "info string bench position {} label {} bestmove {} score {} depth {} nodes {}",
                                position.index,
                                position.label,
                                position.best_move,
                                position.score,
                                position.depth,
                                position.nodes,
                            );
                        }
                        println!(
                            "info string bench complete version {} mode {} threads 1 positions {} depth {} nodes {} time {} nps {} checksum {:016x}",
                            bench::BENCH_VERSION,
                            report.mode,
                            report.positions.len(),
                            bench::BENCH_DEPTH,
                            report.nodes,
                            report.time_ms,
                            report.nps,
                            report.checksum,
                        );
                    }
                    Err(error) => {
                        println!("info string bench error {}", error);
                    }
                }
                io::stdout().flush().ok();
            }
            "setoption" => {
                // setoption name <Name> value <Value>
                if tokens.len() >= 5 && tokens[1] == "name" && tokens[3] == "value" {
                    match tokens[2].to_lowercase().as_str() {
                        "threads" => {
                            if let Ok(n) = tokens[4].parse::<usize>() {
                                engine.num_threads = n.clamp(1, 128);
                            }
                        }
                        name @ ("tal_aggression" | "futility_margin_d1" | "futility_margin_d2" |
                                "aspiration_delta" | "nmp_reduction" | "lmr_move_index" |
                                "se_beta_margin" | "queen_attack_wt" | "castling_bonus" |
                                "early_queen_penalty" | "spec_bonus" | "dynamic_bonus" |
                                "comp_bonus") => {
                            if let Ok(v) = tokens[4].parse::<i32>() {
                                set_tune_param(name, v);
                            }
                        }
                        "iid_enable" => {
                            set_iid_enable(tokens[4].eq_ignore_ascii_case("true"));
                        }
                        _ => {}
                    }
                }
            }
            "quit" => {
                break;
            }
            _ => {}
        }
    }
}

/// Parse "position startpos [moves ...]" or "position fen <fen> [moves ...]"
fn handle_position(tokens: &[&str]) -> Board {
    if tokens.len() < 2 {
        return Board::startpos();
    }

    let (mut board, moves_start) = if tokens[1] == "startpos" {
        let idx = tokens.iter().position(|&t| t == "moves").unwrap_or(tokens.len());
        (Board::startpos(), idx + 1)
    } else if tokens[1] == "fen" {
        // Collect FEN fields (up to 6 tokens after "fen", stopping at "moves")
        let mut fen_parts = Vec::new();
        let mut i = 2;
        while i < tokens.len() && tokens[i] != "moves" && fen_parts.len() < 6 {
            fen_parts.push(tokens[i]);
            i += 1;
        }
        let fen = fen_parts.join(" ");
        let idx = tokens.iter().position(|&t| t == "moves").unwrap_or(tokens.len());
        match Board::from_fen(&fen) {
            Ok(b) => (b, idx + 1),
            Err(_) => return Board::startpos(),
        }
    } else {
        return Board::startpos();
    };

    // Apply moves
    if moves_start < tokens.len() {
        for uci_str in &tokens[moves_start..] {
            if let Some(mv) = parse_uci_move(&board, uci_str) {
                board = movegen::make_move(&board, &mv);
            }
        }
    }

    board
}

/// None means absent; an explicit empty, repeated or invalid list is an error.
/// Match whole UCI strings against generated moves so promotions are distinct
/// and special-move flags, generator order and duplicate handling stay exact.
fn parse_searchmoves(board: &Board, tokens: &[&str]) -> Result<Option<Vec<movegen::Move>>, ()> {
    let Some(index) = tokens.iter().position(|&t| t == "searchmoves") else {
        return Ok(None);
    };
    let tail = &tokens[index + 1..];
    if tail.contains(&"searchmoves") {
        return Err(());
    }
    let mut requested: std::collections::HashSet<_> = tail
        .iter()
        .copied()
        .take_while(|t| {
            !matches!(
                *t,
                "ponder" | "wtime" | "btime" | "winc" | "binc" | "movestogo"
                    | "depth" | "nodes" | "mate" | "movetime" | "infinite"
            )
        })
        .collect();
    let mut legal = movegen::generate_moves(board);
    legal.retain(|mv| requested.remove(mv.to_uci().as_str()));
    if legal.is_empty() || !requested.is_empty() {
        return Err(());
    }
    Ok(Some(legal))
}

/// Parse a u64 value for a named key in "go" tokens (e.g. "wtime", "btime").
fn parse_go_u64(tokens: &[&str], key: &str) -> Option<u64> {
    let idx = tokens.iter().position(|&t| t == key)?;
    tokens.get(idx + 1)?.parse::<u64>().ok()
}

/// Compute a search duration from "go" tokens and the side to move.
/// Returns Some(Duration) for movetime/wtime/btime, None if no time info.
fn parse_go_deadline(tokens: &[&str], white_to_move: bool) -> Option<std::time::Duration> {
    use std::time::Duration;

    // movetime N: use N ms exactly, minus safety margin.
    if let Some(mt) = parse_go_u64(tokens, "movetime") {
        return Some(Duration::from_millis(mt.saturating_sub(50).max(1)));
    }

    // wtime/btime: compute allocation.
    let (time_key, inc_key) = if white_to_move { ("wtime", "winc") } else { ("btime", "binc") };
    let time_left = parse_go_u64(tokens, time_key)?;
    let increment  = parse_go_u64(tokens, inc_key).unwrap_or(0);
    let moves_to_go = parse_go_u64(tokens, "movestogo").unwrap_or(30);

    // Allocation: (time / moves_to_go) + increment, capped at 25% of clock,
    // minus 50ms safety, minimum 10ms.
    let base      = time_left / moves_to_go.max(1);
    let allocated = base + increment;
    let ceiling   = time_left / 4;
    let safe      = allocated.min(ceiling).saturating_sub(50).max(10);

    Some(Duration::from_millis(safe))
}

/// Parse depth from "go depth N". Default to 4 if not specified.
fn parse_go_depth(tokens: &[&str]) -> u32 {
    for i in 0..tokens.len().saturating_sub(1) {
        if tokens[i] == "depth" {
            if let Ok(d) = tokens[i + 1].parse::<u32>() {
                return d;
            }
        }
    }
    4
}

/// Parse node limit from "go nodes N". Returns None if not specified.
fn parse_go_nodes(tokens: &[&str]) -> Option<u64> {
    for i in 0..tokens.len().saturating_sub(1) {
        if tokens[i] == "nodes" {
            if let Ok(n) = tokens[i + 1].parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
mod searchmoves_tests {
    use super::*;

    fn allowed(board: &Board, go: &str) -> Vec<movegen::Move> {
        parse_searchmoves(board, &go.split_whitespace().collect::<Vec<_>>())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn absent_is_distinct_from_empty_or_invalid() {
        let board = Board::startpos();
        for go in [
            "go searchmoves",
            "go searchmoves depth 1",
            "go searchmoves 0000",
            "go searchmoves e2e4 e7e5",
            "go searchmoves e2e4q",
            "go searchmoves e2e4junk",
            "go searchmoves é",
            "go searchmoves e2e4 depth 1 searchmoves d2d4",
        ] {
            let tokens = go.split_whitespace().collect::<Vec<_>>();
            assert!(parse_searchmoves(&board, &tokens).is_err(), "{go}");
        }
        assert!(parse_searchmoves(&board, &["go", "depth", "1"]).unwrap().is_none());
    }

    #[test]
    fn restriction_is_a_set_in_legal_generator_order() {
        let board = Board::startpos();
        let expected: Vec<_> = movegen::generate_moves(&board)
            .iter()
            .map(movegen::Move::to_uci)
            .filter(|m| m == "d2d4" || m == "e2e4")
            .collect();
        for go in [
            "go searchmoves e2e4 d2d4 e2e4 depth 2",
            "go nodes 500 searchmoves d2d4 e2e4",
            "go wtime 1000 searchmoves e2e4 d2d4 btime 2000 winc 0 binc 0",
        ] {
            let moves = allowed(&board, go);
            assert_eq!(moves.iter().map(movegen::Move::to_uci).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn exact_promotions_and_generated_special_flags() {
        let board = Board::from_fen("8/k1P5/2K5/8/8/8/8/8 w - - 2 40").unwrap();
        for token in ["c7c8q", "c7c8r", "c7c8b", "c7c8n"] {
            let moves = allowed(&board, &format!("go searchmoves {token}"));
            assert_eq!(moves.len(), 1);
            assert_eq!(moves[0].to_uci(), token);
        }
        for token in ["c7c8", "c7c8k", "c7c8qq"] {
            assert!(parse_searchmoves(&board, &["go", "searchmoves", token]).is_err());
        }
        let castle = Board::from_fen("4k3/8/8/8/8/8/8/4K2R w K - 0 1").unwrap();
        let ep = Board::from_fen("k7/8/8/3pP3/8/8/8/7K w - d6 0 36").unwrap();
        assert_ne!(allowed(&castle, "go searchmoves e1g1")[0].flags & movegen::FLAG_CASTLING, 0);
        assert_ne!(allowed(&ep, "go searchmoves e5d6")[0].flags & movegen::FLAG_EN_PASSANT, 0);
    }

    #[test]
    fn tablebase_shortlists_apply_after_position_history() {
        for (position, list) in [
            ("position fen 8/8/2k5/4P3/8/3K4/8/8 b - - 0 37 moves c6d7 d3e4", "d7e8 d7d8 d7e7"),
            ("position fen 8/5k2/8/2P5/4K3/8/8/6rR b - - 0 37 moves g1g4 e4f5", "g4g8 g4d4 g4g3 g4g2"),
        ] {
            let board = handle_position(&position.split_whitespace().collect::<Vec<_>>());
            let moves = allowed(&board, &format!("go searchmoves {list}"));
            assert_eq!(moves.len(), list.split_whitespace().count());
            let result = search::best_move_from_root(&board, 2, None, moves.clone()).unwrap();
            assert!(list.split_whitespace().any(|m| m == result.best_move.to_uci()));
            let result = best_move_nodes(&board, 500, None, None, 2, Some(moves)).unwrap();
            assert!(list.split_whitespace().any(|m| m == result.best_move.to_uci()));
        }
    }
}
