//! Named keys for [`crate::Calculator::send_key`] (protocol.md §11).
//!
//! The codes are tilibs' `keysnsp.h` table (196 entries; verified on a CX II: Esc, Home, Enter, Menu, Up, Right,
//! Backspace, Ctrl+S, and the letters, digits and signs of `string(x^2+1/6-3)` and `saved-2026`); each is
//! `ascii, scancode, modifier`. A few entries of that table share a code (`CTRL_A` is `A`, `SHIFT_BACKSPACE`
//! is `BACKSPACE`, `CTRL_PI` is `SHIFT_DOWN`); they are kept as published.
//!
//! ```
//! use nspire_link::keys;
//!
//! assert_eq!(keys::by_name("esc"), Some(keys::ESC));
//! let typed = keys::text("x^2").unwrap();
//! assert_eq!(typed, [keys::X, keys::POWER, keys::TWO]);
//! assert_eq!(keys::text("x²").unwrap_err().0, '²');
//! ```

use crate::types::Key;

impl Key {
	/// Build a key from tilibs' packed `0xAASSMM` code (ascii, scancode, modifier).
	pub const fn from_code(code: u32) -> Key {
		Key {
			ascii: (code >> 16) as u8,
			scancode: (code >> 8) as u8,
			modifier: code as u8,
		}
	}
}

macro_rules! keys {
	($($name:ident = $code:literal, $doc:literal;)*) => {
		$(
			#[doc = $doc]
			pub const $name: Key = Key::from_code($code);
		)*

		/// Every named key with its constant's name, in keypad order.
		pub const ALL: &[(&str, Key)] = &[$((stringify!($name), $name)),*];
	};
}

keys! {
	ESC = 0x1B9600, "Esc";
	CTRL_ESC = 0x00EF00, "Ctrl + esc";
	TAB = 0x099500, "Tab";
	SHIFT_TAB = 0x7C9500, "Shift + tab";
	CTRL_TAB = 0x00ED00, "Ctrl + tab";
	HOME = 0x00FD00, "Home (on/home)";
	CTRL_HOME = 0x00FE00, "Ctrl + home (on/home)";
	MENU = 0x003600, "Menu";
	CTRL_MENU = 0x00CE00, "Ctrl + menu";
	CONTEXT_MENU = 0x00A000, "Context menu (touchpad)";
	CLICK = 0x00AD00, "Click (touchpad centre)";
	CTRL_CLICK = 0x00AC00, "Ctrl + click (touchpad centre)";
	SHIFT_GRAB = 0x00F900, "Shift + grab (touchpad)";
	LEFT = 0x000700, "Left arrow";
	SHIFT_LEFT = 0x00F100, "Shift + left arrow";
	SHIFT_HOLD_LEFT = 0x000703, "Left arrow with shift held (modifier 3)";
	CTRL_LEFT = 0x00DA00, "Ctrl + left arrow";
	RIGHT = 0x002700, "Right arrow";
	SHIFT_RIGHT = 0x00F200, "Shift + right arrow";
	SHIFT_HOLD_RIGHT = 0x002703, "Right arrow with shift held (modifier 3)";
	CTRL_RIGHT = 0x00DB00, "Ctrl + right arrow";
	UP = 0x001700, "Up arrow";
	SHIFT_UP = 0x00F300, "Shift + up arrow";
	SHIFT_HOLD_UP = 0x001703, "Up arrow with shift held (modifier 3)";
	CTRL_UP = 0x00DC00, "Ctrl + up arrow";
	DOWN = 0x003700, "Down arrow";
	SHIFT_DOWN = 0x00F400, "Shift + down arrow";
	SHIFT_HOLD_DOWN = 0x003703, "Down arrow with shift held (modifier 3)";
	CTRL_DOWN = 0x00DD00, "Ctrl + down arrow";
	EQUAL = 0x3D7500, "`=`";
	CTRL_EQUAL = 0x00E900, "Ctrl + `=`";
	SUCH_THAT = 0x7CED00, "`|` (such that, ctrl + `=`)";
	A = 0x616600, "`a`";
	SHIFT_A = 0x416600, "`A`";
	CTRL_A = 0x616600, "Ctrl + a";
	B = 0x624600, "`b`";
	SHIFT_B = 0x424600, "`B`";
	CTRL_B = 0x02B100, "Ctrl + b";
	C = 0x632600, "`c`";
	SHIFT_C = 0x432600, "`C`";
	CTRL_C = 0x03B200, "Ctrl + c";
	FLAG = 0x00A700, "Flag key";
	CTRL_FLAG = 0x00F800, "Ctrl + flag key";
	LESS_THAN = 0x3CA600, "`<`";
	CTRL_LESS_THAN = 0x00CF00, "Ctrl + `<`";
	D = 0x648500, "`d`";
	SHIFT_D = 0x448500, "`D`";
	CTRL_D = 0x04B300, "Ctrl + d";
	E = 0x656500, "`e`";
	SHIFT_E = 0x456500, "`E`";
	CTRL_E = 0x05B400, "Ctrl + e";
	F = 0x664500, "`f`";
	SHIFT_F = 0x464500, "`F`";
	CTRL_F = 0x06B500, "Ctrl + f";
	G = 0x672500, "`g`";
	SHIFT_G = 0x472500, "`G`";
	CTRL_G = 0x07B600, "Ctrl + g";
	TILDE = 0x27F500, "`'` (apostrophe; tilibs calls it TILDE)";
	CTRL_TILDE = 0x240500, "`$` (ctrl on the apostrophe key)";
	GREATER_THAN = 0x3E8600, "`>`";
	CTRL_GREATER_THAN = 0x00DE00, "Ctrl + `>`";
	H = 0x688400, "`h`";
	SHIFT_H = 0x488400, "`H`";
	CTRL_H = 0x08B700, "Ctrl + h";
	I = 0x696400, "`i`";
	SHIFT_I = 0x496400, "`I`";
	CTRL_I = 0x09B800, "Ctrl + i";
	J = 0x6A4400, "`j`";
	SHIFT_J = 0x4A4400, "`J`";
	CTRL_J = 0x0AB900, "Ctrl + j";
	K = 0x6B2400, "`k`";
	SHIFT_K = 0x4B2400, "`K`";
	CTRL_K = 0x0BBA00, "Ctrl + k";
	QUOTE = 0x22A100, "`\"`";
	IMAGINARY = 0x00A200, "Imaginary unit *i*";
	CTRL_IMAGINARY = 0x00A100, "Ctrl + imaginary unit *i*";
	L = 0x6C8300, "`l`";
	SHIFT_L = 0x4C8300, "`L`";
	CTRL_L = 0x0CBB00, "Ctrl + l";
	M = 0x6D6300, "`m`";
	SHIFT_M = 0x4D6300, "`M`";
	CTRL_M = 0x0DBC00, "Ctrl + m";
	N = 0x6E4300, "`n`";
	SHIFT_N = 0x4E4300, "`N`";
	CTRL_N = 0x0EBD00, "Ctrl + n";
	O = 0x6F2300, "`o`";
	SHIFT_O = 0x4F2300, "`O`";
	CTRL_O = 0x0FBE00, "Ctrl + o";
	COLON = 0x3A0100, "`:`";
	CTRL_COLON = 0x3B0200, "`;`";
	EXP = 0x00A400, "EE (exponent)";
	P = 0x708200, "`p`";
	SHIFT_P = 0x508200, "`P`";
	CTRL_P = 0x10BF00, "Ctrl + p";
	Q = 0x716200, "`q`";
	SHIFT_Q = 0x516200, "`Q`";
	CTRL_Q = 0x11C000, "Ctrl + q";
	R = 0x724200, "`r`";
	SHIFT_R = 0x524200, "`R`";
	CTRL_R = 0x12C100, "Ctrl + r";
	S = 0x732200, "`s`";
	SHIFT_S = 0x532200, "`S`";
	CTRL_S = 0x13C200, "Ctrl + s";
	QUESTION_MARK = 0x3F0300, "`?`";
	CTRL_QUESTION_MARK = 0x00CB00, "Ctrl + `?`";
	PI = 0x00A300, "π";
	CTRL_PI = 0x00F400, "Ctrl + π";
	T = 0x748100, "`t`";
	SHIFT_T = 0x548100, "`T`";
	CTRL_T = 0x14C300, "Ctrl + t";
	U = 0x756100, "`u`";
	SHIFT_U = 0x556100, "`U`";
	CTRL_U = 0x15C400, "Ctrl + u";
	V = 0x764100, "`v`";
	SHIFT_V = 0x564100, "`V`";
	CTRL_V = 0x16C500, "Ctrl + v";
	W = 0x772100, "`w`";
	SHIFT_W = 0x572100, "`W`";
	CTRL_W = 0x17C600, "Ctrl + w";
	COMMA = 0x2CA000, "`,`";
	THETA = 0x880600, "θ";
	X = 0x788000, "`x`";
	SHIFT_X = 0x588000, "`X`";
	CTRL_X = 0x18C700, "Ctrl + x";
	Y = 0x796000, "`y`";
	SHIFT_Y = 0x596000, "`Y`";
	CTRL_Y = 0x19C800, "Ctrl + y";
	Z = 0x7A4000, "`z`";
	SHIFT_Z = 0x5A4000, "`Z`";
	CTRL_Z = 0x1AC900, "Ctrl + z";
	SPACE = 0x202000, "Space";
	CTRL_SPACE = 0x00CD00, "Ctrl + space";
	NEW_LINE = 0x000A00, "New line";
	CTRL = 0x00AA04, "Ctrl held";
	SHIFT = 0x00AB03, "Shift held";
	CTRL_SHIFT = 0x00AB07, "Ctrl + shift held";
	BACKSPACE = 0x081500, "Del (backspace)";
	SHIFT_BACKSPACE = 0x081500, "Shift + del (backspace)";
	CTRL_BACKSPACE = 0x00E304, "Ctrl + del (backspace)";
	VAR = 0x00AF00, "Var";
	CTRL_VAR = 0x00A800, "Ctrl + var";
	LEFT_PAREN = 0x285500, "`(`";
	CTRL_LEFT_PAREN = 0x00E700, "Ctrl + `(`";
	RIGHT_PAREN = 0x293500, "`)`";
	CTRL_RIGHT_PAREN = 0x00E500, "Ctrl + `)`";
	CATALOG = 0x009100, "Catalog";
	CTRL_CATALOG = 0x00EE00, "Ctrl + catalog";
	POWER = 0x5E9300, "`^` (power)";
	CTRL_POWER = 0x00EB00, "Ctrl + `^` (power)";
	SIN = 0x007400, "sin";
	CTRL_SIN = 0x00E800, "Ctrl + sin";
	COS = 0x005400, "cos";
	CTRL_COS = 0x00E600, "Ctrl + cos";
	TAN = 0x003400, "tan";
	CTRL_TAN = 0x00E400, "Ctrl + tan";
	SLASH = 0x2F1400, "`/` (divide)";
	CTRL_SLASH = 0x00E200, "Ctrl + `/` (divide)";
	SQUARE = 0x009300, "x² (square)";
	CTRL_SQUARE = 0x009200, "Ctrl + x² (square)";
	SEVEN = 0x377100, "`7`";
	CTRL_SEVEN = 0x00D700, "Ctrl + `7`";
	EIGHT = 0x385100, "`8`";
	CTRL_EIGHT = 0x00D800, "Ctrl + `8`";
	NINE = 0x393100, "`9`";
	CTRL_NINE = 0x00D900, "Ctrl + `9`";
	TIMES = 0x2A1300, "`*` (multiply)";
	CTRL_TIMES = 0x00E100, "Ctrl + `*` (multiply)";
	TEN_POWER = 0x00EC00, "10^x";
	CTRL_TEN_POWER = 0x009400, "Ctrl + 10^x";
	FOUR = 0x347200, "`4`";
	CTRL_FOUR = 0x00D400, "Ctrl + `4`";
	FIVE = 0x355200, "`5`";
	CTRL_FIVE = 0x00D500, "Ctrl + `5`";
	SIX = 0x363200, "`6`";
	CTRL_SIX = 0x00D600, "Ctrl + `6`";
	MINUS = 0x2D1200, "`-` (subtract)";
	CTRL_MINUS = 0x00E000, "Ctrl + `-` (subtract)";
	E_POWER = 0x00CA00, "e^x";
	CTRL_E_POWER = 0x00A900, "Ctrl + e^x";
	ONE = 0x317300, "`1`";
	CTRL_ONE = 0x00D100, "Ctrl + `1`";
	TWO = 0x325300, "`2`";
	CTRL_TWO = 0x00D200, "Ctrl + `2`";
	THREE = 0x333300, "`3`";
	CTRL_THREE = 0x00D300, "Ctrl + `3`";
	PLUS = 0x2B1100, "`+`";
	CTRL_PLUS = 0x00DF00, "Ctrl + `+`";
	ON = 0x000B00, "On";
	CTRL_ON = 0x00F000, "Ctrl + on";
	ZERO = 0x305000, "`0`";
	CTRL_ZERO = 0x00D000, "Ctrl + `0`";
	POINT = 0x2E7000, "`.` (decimal point)";
	NEG = 0xB13000, "(−) negative sign";
	CTRL_NEG = 0x00AE00, "Ctrl + (−) negative sign";
	ENTER = 0x0D1000, "Enter";
	CTRL_ENTER = 0x00A600, "Ctrl + enter";
}

/// Look up a key by its constant's name, ignoring case (`"esc"`, `"Ctrl_Home"`).
pub fn by_name(name: &str) -> Option<Key> {
	ALL.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|&(_, k)| k)
}

/// A character with no key in [`text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("no key types {0:?}")]
pub struct UnsupportedChar(pub char);

/// The key that types one character: ASCII letters, digits, space, newline, tab, the punctuation printed on
/// the keypad (`= < > ( ) , . : ; ? ' " $ | ^ / * - +`), `π` and `θ`.
pub fn for_char(c: char) -> Option<Key> {
	Some(match c {
		'a'..='z' | 'A'..='Z' => {
			let lower = c.to_ascii_lowercase();
			let key = LETTERS[usize::from(lower as u8 - b'a')];
			if c.is_ascii_uppercase() {
				Key { ascii: c as u8, ..key }
			} else {
				key
			}
		}
		'0'..='9' => DIGITS[usize::from(c as u8 - b'0')],
		' ' => SPACE,
		'\n' => NEW_LINE,
		'\t' => TAB,
		'=' => EQUAL,
		'<' => LESS_THAN,
		'>' => GREATER_THAN,
		'(' => LEFT_PAREN,
		')' => RIGHT_PAREN,
		',' => COMMA,
		'.' => POINT,
		':' => COLON,
		';' => CTRL_COLON,
		'?' => QUESTION_MARK,
		'\'' => TILDE,
		'"' => QUOTE,
		'$' => CTRL_TILDE,
		'|' => SUCH_THAT,
		'^' => POWER,
		'/' => SLASH,
		'*' => TIMES,
		'-' => MINUS,
		'+' => PLUS,
		'π' => PI,
		'θ' => THETA,
		_ => return None,
	})
}

/// The key presses that type `s`, or the first character no key types.
pub fn text(s: &str) -> Result<Vec<Key>, UnsupportedChar> {
	s.chars().map(|c| for_char(c).ok_or(UnsupportedChar(c))).collect()
}

const LETTERS: [Key; 26] = [
	A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
];
const DIGITS: [Key; 10] = [ZERO, ONE, TWO, THREE, FOUR, FIVE, SIX, SEVEN, EIGHT, NINE];

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn table() {
		assert_eq!(ALL.len(), 196);
		assert_eq!(
			ESC,
			Key {
				ascii: 0x1B,
				scancode: 0x96,
				modifier: 0
			}
		);
		assert_eq!(
			HOME,
			Key {
				ascii: 0,
				scancode: 0xFD,
				modifier: 0
			}
		);
		assert_eq!(
			ENTER,
			Key {
				ascii: 0x0D,
				scancode: 0x10,
				modifier: 0
			}
		);
		assert_eq!(
			MENU,
			Key {
				ascii: 0,
				scancode: 0x36,
				modifier: 0
			}
		);
		assert_eq!(
			TAB,
			Key {
				ascii: 0x09,
				scancode: 0x95,
				modifier: 0
			}
		);
		assert_eq!(
			BACKSPACE,
			Key {
				ascii: 0x08,
				scancode: 0x15,
				modifier: 0
			}
		);
		assert_eq!(
			CLICK,
			Key {
				ascii: 0,
				scancode: 0xAD,
				modifier: 0
			}
		);
		assert_eq!(
			ZERO,
			Key {
				ascii: b'0',
				scancode: 0x50,
				modifier: 0
			}
		);
		assert_eq!(
			NINE,
			Key {
				ascii: b'9',
				scancode: 0x31,
				modifier: 0
			}
		);
		assert_eq!(
			A,
			Key {
				ascii: b'a',
				scancode: 0x66,
				modifier: 0
			}
		);
		assert_eq!(
			Z,
			Key {
				ascii: b'z',
				scancode: 0x40,
				modifier: 0
			}
		);
		assert_eq!(SHIFT_HOLD_UP.modifier, 3);
		assert_eq!(CTRL.modifier, 4);
		let mut names: Vec<&str> = ALL.iter().map(|(n, _)| *n).collect();
		names.sort_unstable();
		names.dedup();
		assert_eq!(names.len(), ALL.len(), "duplicate names");
	}

	#[test]
	fn lookup_and_text() {
		assert_eq!(by_name("HOME"), Some(HOME));
		assert_eq!(by_name("ctrl_home"), Some(CTRL_HOME));
		assert_eq!(by_name("nope"), None);
		assert_eq!(text("Ab1").unwrap(), [SHIFT_A, B, ONE]);
		assert_eq!(text("").unwrap(), []);
		assert_eq!(text("é"), Err(UnsupportedChar('é')));
		for (c, k) in [
			('(', LEFT_PAREN),
			('π', PI),
			(';', CTRL_COLON),
			('\'', TILDE),
			('|', SUCH_THAT),
		] {
			assert_eq!(for_char(c), Some(k));
		}
		for c in ('a'..='z').chain('A'..='Z').chain('0'..='9') {
			let k = for_char(c).unwrap();
			assert_eq!(k.ascii, c as u8);
			assert_eq!(k.modifier, 0);
		}
	}
}
