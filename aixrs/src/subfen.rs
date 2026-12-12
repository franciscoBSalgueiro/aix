use crate::ffi::{DecodeError, Fen, Subfen};
use aix_chess_compression::{Decode, Decoder, EncodedGame};
use shakmaty::{
    fen::{Fen as ShakmatyFen, ParseFenError},
    Board, CastlingMode, Chess, Color, FromSetup, Position,
};

const SECOND_RANK: u64 = 0x0000_0000_0000_ff00;
const SEVENTH_RANK: u64 = 0x00ff_0000_0000_0000;
const HOME: u64 = SECOND_RANK | SEVENTH_RANK;

pub fn try_parse(subfen: &[u8]) -> Result<Subfen, ParseFenError> {
    let board = Board::from_ascii_board_fen(subfen)?;
    Ok(subfen_from_board(&board))
}

pub fn try_parse_fen(fen: &[u8]) -> Result<Fen, ParseFenError> {
    let parsed = ShakmatyFen::from_ascii(fen)?;
    let setup = parsed.as_setup();
    let castling_rights = CastlingMode::detect(setup);
    let position: Chess = Chess::from_setup(setup.clone(), castling_rights).map_err(
        |_| ParseFenError::InvalidFen, // Map any error to InvalidFen for simplicity
    )?;
    let subfen = subfen_from_board(position.board());
    Ok(Fen {
        white: subfen.white,
        black: subfen.black,
        king: subfen.king,
        queen: subfen.queen,
        rook: subfen.rook,
        bishop: subfen.bishop,
        knight: subfen.knight,
        pawn: subfen.pawn,
        white_to_move: position.turn() == Color::White,
        castling_rights: position.castles().castling_rights().0,
        ep_square: position
            .legal_ep_square()
            .map(|square| square.to_u32() as i8)
            .unwrap_or(-1),
    })
}

fn subfen_from_board(board: &Board) -> Subfen {
    Subfen {
        white: board.white().0,
        black: board.black().0,
        king: board.kings().0,
        queen: board.queens().0,
        rook: board.rooks().0,
        bishop: board.bishops().0,
        knight: board.knights().0,
        pawn: board.pawns().0,
    }
}

pub fn matches(subfen: Subfen, game: &[u8]) -> Result<bool, crate::ffi::DecodeError> {
    matches_with_initial_fen(subfen, game, None)
}

pub fn matches_with_initial_fen(
    subfen: Subfen,
    game: &[u8],
    initial_fen: Option<&str>,
) -> Result<bool, crate::ffi::DecodeError> {
    let encoded = EncodedGame::from_bytes(game)?;
    let decoder = Decoder::new_with_initial_fen(&encoded, initial_fen)?;
    for position in decoder.into_iter_positions() {
        let position = position?;
        let board = position.board();
        if matches_board(&subfen, board) {
            return Ok(true);
        }
    }

    Ok(false)
}

pub fn matches_fen(fen: Fen, game: &[u8]) -> Result<bool, crate::ffi::DecodeError> {
    matches_fen_with_initial_fen(fen, game, None)
}

pub fn matches_fen_ply(fen: Fen, game: &[u8]) -> Result<u16, crate::ffi::DecodeError> {
    matches_fen_ply_with_initial_fen(fen, game, None)
}

pub fn matches_fen_with_initial_fen(
    fen: Fen,
    game: &[u8],
    initial_fen: Option<&str>,
) -> Result<bool, crate::ffi::DecodeError> {
    match matches_fen_ply_with_initial_fen(fen, game, initial_fen) {
        Ok(_) => Ok(true),
        Err(DecodeError::NoErrorNoValue) => Ok(false),
        Err(err) => Err(err),
    }
}

pub fn matches_fen_ply_with_initial_fen(
    fen: Fen,
    game: &[u8],
    initial_fen: Option<&str>,
) -> Result<u16, DecodeError> {
    find_fen(&fen, game, initial_fen, false).map(|(ply, _)| ply)
}

// Locate the first matching ply and optionally read its continuation in the
// same pass. Only the low format supports custom starts.
fn find_fen(
    fen: &Fen,
    game: &[u8],
    initial_fen: Option<&str>,
    want_next: bool,
) -> Result<(u16, u32), DecodeError> {
    let target_home = fen.pawn & ((fen.white & SECOND_RANK) | (fen.black & SEVENTH_RANK));
    let occupied = fen.white | fen.black;
    let target_count = occupied.count_ones() as usize;

    // Low games end in a zero format byte. Avoid constructing a decoder
    // or an EncodedGame for definite misses and ordinary opening moves.
    if initial_fen.is_none() && game.last() == Some(&0) {
        if excludes_position(game, target_home, target_count, occupied) {
            return Err(DecodeError::NoErrorNoValue);
        }
        if target_home == HOME && matches_fen_state(fen, &Chess::new()) {
            if !want_next || game.len() == 1 {
                return Ok((0, 0));
            }
            // Only a pawn or knight can move first. No castling or promotion
            // conversion is needed, and both squares already use UCI indexing.
            if let [from @ (1 | 6 | 8..=15), to @ 0..=63, _, ..] = game {
                return Ok((0, 1 + u32::from(*from) + (u32::from(*to) << 6)));
            }
        }
    }

    let encoded = EncodedGame::from_bytes(game)?;
    let mut decoder = Decoder::new_with_initial_fen(&encoded, initial_fen)?;
    let mut ply = 0u16;
    let at_target = match &decoder {
        Decoder::Naive(d) => matches_fen_state(fen, d.position()),
        _ => matches_fen_state(fen, &Chess::new()),
    };
    if !at_target {
        loop {
            let position = decoder
                .next_position()
                .ok_or(DecodeError::NoErrorNoValue)??;
            ply = ply.saturating_add(1);
            let board = position.board();
            let home = board.pawns().0
                & ((board.white().0 & SECOND_RANK) | (board.black().0 & SEVENTH_RANK));
            if target_home & !home != 0
                || board.occupied().count() < target_count
                || fen.castling_rights & !position.castles().castling_rights().0 != 0
            {
                return Err(DecodeError::NoErrorNoValue);
            }
            if matches_fen_state(fen, position) {
                break;
            }
        }
    }
    let next = if want_next {
        continuation(&mut decoder)?
    } else {
        0
    };
    Ok((ply, next))
}

pub fn matches_board(subfen: &Subfen, board: &Board) -> bool {
    (board.white().0 & subfen.white) == subfen.white
        && (board.black().0 & subfen.black) == subfen.black
        && (board.kings().0 & subfen.king) == subfen.king
        && (board.queens().0 & subfen.queen) == subfen.queen
        && (board.rooks().0 & subfen.rook) == subfen.rook
        && (board.bishops().0 & subfen.bishop) == subfen.bishop
        && (board.knights().0 & subfen.knight) == subfen.knight
        && (board.pawns().0 & subfen.pawn) == subfen.pawn
}

fn matches_fen_state(fen: &Fen, position: &Chess) -> bool {
    let board = position.board();
    board.white().0 == fen.white
        && board.black().0 == fen.black
        && board.kings().0 == fen.king
        && board.queens().0 == fen.queen
        && board.rooks().0 == fen.rook
        && board.bishops().0 == fen.bishop
        && board.knights().0 == fen.knight
        && board.pawns().0 == fen.pawn
        && (position.turn() == Color::White) == fen.white_to_move
        && position.castles().castling_rights().0 == fen.castling_rights
        && position
            .legal_ep_square()
            .map(|square| square.to_u32() as i8)
            .unwrap_or(-1)
            == fen.ep_square
}

/// Finds the first occurrence and returns its next move in one decoding pass.
/// Zero means the game ended at the target. Otherwise the value is one plus
/// from | (to << 6) | (promotion ASCII << 12). NoErrorNoValue means no match.
pub fn next_move_at_fen(
    fen: &Fen,
    game: &[u8],
    initial_fen: Option<&str>,
) -> Result<u32, crate::ffi::DecodeError> {
    find_fen(fen, game, initial_fen, true).map(|(_, next)| next)
}

fn continuation(decoder: &mut Decoder<'_>) -> Result<u32, DecodeError> {
    let Some(m) = decoder.next_move() else {
        return Ok(0);
    };
    let m = m?;
    let to = if let shakmaty::Move::Castle { king, rook } = m {
        let side = shakmaty::CastlingSide::from_king_side(king < rook);
        shakmaty::Square::from_coords(side.king_to_file(), king.rank())
    } else {
        m.to()
    };
    let from = m
        .from()
        .ok_or(crate::ffi::DecodeError::InvalidDataDuringDecoding)?;
    let promotion = m.promotion().map(|p| p.char() as u32).unwrap_or(0);
    Ok(1 + (from as u32 | ((to as u32) << 6) | (promotion << 12)))
}

/// Necessary conditions for a standard-start low-encoded game. Every missing
/// home pawn must have moved or been captured, and every occupied square on
/// ranks 3 through 6 must have been visited. Castling only affects the back
/// ranks and en passant never removes a pawn from its home square.
fn excludes_position(game: &[u8], target_home: u64, target_count: usize, occupied: u64) -> bool {
    const MIDDLE: u64 = 0x0000_ffff_ffff_0000;
    let mut required = (HOME & !target_home) | (occupied & MIDDLE);
    let mut count = 32usize;
    if (required == 0 && target_count == count) || game.len() % 2 != 1 {
        return false;
    }
    // With no home pawns the square check rarely stops early. Count capture
    // flags four records at a time for a cheap upper bound. Variation markers
    // and moves can only inflate this bound.
    if target_home == 0 {
        let mut chunks = game[..game.len() - 1].chunks_exact(8);
        let captures: usize = chunks
            .by_ref()
            .map(|chunk| {
                (u64::from_le_bytes(chunk.try_into().unwrap()) & 0x0080_0080_0080_0080).count_ones()
                    as usize
            })
            .sum();
        // Preserve the decoder fallback for malformed variation markers.
        if captures + chunks.remainder().len() / 2 + target_count < 32 && !game.contains(&255) {
            return true;
        }
    }
    let mut depth = 0u32;
    for pair in game[..game.len() - 1].chunks_exact(2) {
        match pair {
            [255, 255] => {
                depth += 1;
                continue;
            }
            [255, 254] => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                continue;
            }
            [255, _] => return false,
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        let touched = (1u64 << (pair[0] & 63)) | (1u64 << (pair[1] & 63));
        if touched & target_home != 0 {
            return true;
        }
        if pair[0] & 128 != 0 {
            if count <= target_count {
                return true;
            }
            count -= 1;
        }
        required &= !touched;
        if required == 0 && count == target_count {
            return false;
        }
    }
    // Let the decoder report unterminated variations.
    depth == 0
}

#[cfg(test)]
mod next_move_tests {
    use super::*;
    use aix_chess_compression::{CompressionLevel, Encode, Encoder};

    #[test]
    fn capture_bound_includes_tail_records() {
        // Remove every home pawn and put the final capture in a partial block.
        let mut moves = Vec::new();
        for from in (8..16).chain(48..56) {
            moves.extend_from_slice(&[from | 128, 24]);
        }
        moves.extend_from_slice(&[24 | 128, 32, 0]);
        assert!(!excludes_position(&moves, 0, 15, 0));
        assert!(excludes_position(&moves, 0, 14, 0));
    }

    #[test]
    fn capture_prefilter_requires_compatible_count_on_mainline() {
        let home = HOME;
        assert!(excludes_position(&[0], home, 31, 0));
        assert!(!excludes_position(&[24 | 128, 32, 0], home, 31, 0));
        assert!(excludes_position(&[24 | 128, 32, 0], home, 30, 0));
        // Captures inside nested variations must not reduce mainline material.
        assert!(excludes_position(
            &[255, 255, 255, 255, 152, 32, 255, 254, 255, 254, 0],
            home,
            31,
            0
        ));
        // Promotion alone preserves total material; capture-promotion loses one.
        let missing_a7 = home & !(1 << 48);
        assert!(excludes_position(&[48 | 64, 56, 0], missing_a7, 31, 0));
        assert!(!excludes_position(
            &[48 | 64 | 128, 57, 0],
            missing_a7,
            31,
            0
        ));
    }

    #[test]
    fn prefilter_requires_middle_squares_on_the_mainline() {
        let home = HOME & !(1 << 12);
        let e4 = 1 << 28;
        // e3 and e4 have the same home pawns and piece count.
        assert!(excludes_position(&[12, 20, 0], home, 32, e4));
        assert!(excludes_position(
            &[12, 20, 255, 255, 12, 28, 255, 254, 0],
            home,
            32,
            e4
        ));
        assert!(!excludes_position(
            &[12, 20, 62, 45, 20, 28, 0],
            home,
            32,
            e4
        ));
    }

    #[test]
    fn zero_home_prefilter_tracks_mainline_and_falls_back_on_bad_markers() {
        assert!(excludes_position(&[0], 0, 32, 0));
        assert!(excludes_position(&[12, 28, 0], 0, 32, 0));
        let mut departed = Vec::new();
        for sq in (8..16).chain(48..56) {
            departed.extend_from_slice(&[sq, 24]);
        }
        departed.push(0);
        assert!(!excludes_position(&departed, 0, 32, 0));
        // Captures on a home square also remove that pawn from the mask.
        departed[30] = 24 | 128;
        departed[31] = 55;
        assert!(!excludes_position(&departed, 0, 31, 0));
        let mut variation = vec![255, 255, 255, 255];
        variation.extend_from_slice(&departed[..departed.len() - 1]);
        variation.extend_from_slice(&[255, 254, 255, 254, 0]);
        assert!(excludes_position(&variation, 0, 31, 0));
        for malformed in [
            vec![255, 255, 0],
            vec![255, 254, 0],
            vec![255, 1, 0],
            vec![12, 0],
        ] {
            assert!(!excludes_position(&malformed, 0, 32, 0));
            assert!(!excludes_position(&malformed, 0, 2, 0));
        }
    }

    fn check(target: &str, bytes: &[u8], initial: Option<&str>, expected: Option<u32>) {
        let fen = try_parse_fen(target.as_bytes()).unwrap();
        let actual = match next_move_at_fen(&fen, bytes, initial) {
            Ok(m) => Some(m),
            Err(crate::ffi::DecodeError::NoErrorNoValue) => None,
            Err(_) => panic!("unexpected decode error"),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn first_match_survives_transpositions_and_repetitions() {
        // Nf3 Nf6 Ng1 Ng8 e4. The start occurs twice and e4 is reached
        // four plies later than its move counters suggest.
        let game = [6, 21, 62, 45, 21, 6, 45, 62, 12, 28, 0];
        let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -";
        let e4 = "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1";
        check(start, &game, None, Some(1 + 6 + (21 << 6)));
        check(e4, &game, None, Some(0));
        assert_eq!(
            matches_fen_ply(try_parse_fen(e4.as_bytes()).unwrap(), &game).ok(),
            Some(5)
        );
        check(start, &[0], None, Some(0));
    }

    #[test]
    fn legal_en_passant_is_part_of_the_position() {
        // e4 a6 e5 d5. The en passant square is available to White.
        let game = [12, 28, 48, 40, 28, 36, 51, 35, 36 | 128, 43, 0];
        let ep = "rnbqkbnr/1pp1pppp/p7/3pP3/8/8/PPPP1PPP/RNBQKBNR w KQkq d6";
        check(ep, &game, None, Some(1 + 36 + (43 << 6)));
        check(&ep.replace("d6", "-"), &game, None, None);
        let after = "rnbqkbnr/1pp1pppp/p2P4/8/8/8/PPPP1PPP/RNBQKBNR b KQkq -";
        check(after, &game, None, Some(0));
    }

    #[test]
    fn special_moves_and_terminal_positions() {
        let initial = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
        let e4 = "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1";
        check(initial, &[12, 28, 0], None, Some(1 + 12 + (28 << 6)));
        check(e4, &[12, 28, 0], None, Some(0));
        check(e4, &[11, 27, 0], None, None);
        check(
            e4,
            &[12, 28, 255, 255, 11, 27, 255, 254, 52, 36, 0],
            None,
            Some(1 + 52 + (36 << 6)),
        );
        let castle = "4k3/8/8/8/8/8/8/4K2R w K - 0 1";
        check(castle, &[4, 7, 0], Some(castle), Some(1 + 4 + (6 << 6)));
        let promotion = "7k/P7/8/8/8/8/8/7K w - - 0 1";
        check(
            promotion,
            &[48 | 64, 56, 0],
            Some(promotion),
            Some(1 + 48 + (56 << 6) + (('q' as u32) << 12)),
        );
        let ep = "7k/8/8/3pP3/8/8/8/7K w - d6 0 1";
        check(ep, &[36 | 128, 43, 0], Some(ep), Some(1 + 36 + (43 << 6)));
    }

    #[test]
    fn agrees_with_uncompressed_positions_across_encodings() {
        // Deterministic legal games exercise captures, castling rights and
        // arbitrary targets in all three formats.
        for seed in 0..12usize {
            let mut pos = Chess::new();
            let mut positions = vec![pos.clone()];
            let mut moves = Vec::new();
            for ply in 0..100usize {
                let legal = pos.legal_moves();
                if legal.is_empty() {
                    break;
                }
                let m = legal[(seed * 31 + ply * 17) % legal.len()];
                pos.play_unchecked(m);
                moves.push(m);
                positions.push(pos.clone());
            }
            for level in [
                CompressionLevel::Low,
                CompressionLevel::Medium,
                CompressionLevel::High,
            ] {
                let mut encoder = Encoder::new(level);
                for m in &moves {
                    encoder.encode_move(*m).ok().unwrap();
                }
                let bytes = encoder.finish().into_bytes();
                for pos in positions.iter().step_by(7) {
                    let text =
                        ShakmatyFen::from_position(pos, shakmaty::EnPassantMode::Legal).to_string();
                    let target = try_parse_fen(text.as_bytes()).unwrap();
                    // Use the uncompressed game as an independent oracle, including repetitions.
                    let ply = positions
                        .iter()
                        .position(|p| matches_fen_state(&target, p))
                        .unwrap();
                    assert_eq!(
                        matches_fen_ply(try_parse_fen(text.as_bytes()).unwrap(), &bytes).ok(),
                        Some(ply as u16)
                    );
                    assert_eq!(
                        matches_fen(try_parse_fen(text.as_bytes()).unwrap(), &bytes).ok(),
                        Some(true)
                    );
                    let expected = crate::game::from_bytes(&bytes).ok().unwrap();
                    let expected = expected
                        .move_details_iterator()
                        .0
                        .nth(ply)
                        .map(|m| m.ok().unwrap());
                    let expected = expected
                        .map(|m| {
                            1 + m.from as u32 + ((m.to as u32) << 6) + ((m.promotion as u32) << 12)
                        })
                        .unwrap_or(0);
                    assert_eq!(next_move_at_fen(&target, &bytes, None).ok(), Some(expected));
                }
            }
        }
    }
}
