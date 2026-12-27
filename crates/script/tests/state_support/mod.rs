//! Montador de módulos WASM com memória e região de estado.

/// Endereço do acumulador usado por `run`.
pub const COUNTER: i32 = 16;

/// `mem[16] += local.get 0; mem[16]`
const RUN: &[u8] = &[
    0x41, 16, 0x41, 16, 0x28, 2, 0, 0x20, 0, 0x6a, 0x36, 2, 0, 0x41, 16, 0x28, 2, 0,
];
/// `local.get 0; i32.load`
const PEEK: &[u8] = &[0x20, 0, 0x28, 2, 0];

/// Corpo de um export de declaração de estado.
#[derive(Debug, Clone, Copy)]
pub enum Getter {
    /// Export ausente.
    Missing,
    /// `i32.const`.
    Const(i32),
    /// `unreachable`.
    Trap,
    /// Assinatura `(i32) -> i32`.
    WrongType,
}

/// Exporta `run` e `peek`, ambos `(i32) -> i32`.
pub struct Module {
    /// Importa `engine_v1.abi_version` como `(i32) -> i32`.
    pub mistyped_import: bool,
    /// Elementos iniciais de uma tabela `funcref`.
    pub table: Option<u32>,
    /// Exporta a memória (uma página) como `memory`.
    pub export_memory: bool,
    /// `engine_state_ptr`.
    pub ptr: Getter,
    /// `engine_state_len`.
    pub len: Getter,
    /// Valor `i32` inicial num endereço (segmento de dados).
    pub data: Option<(i32, i32)>,
    /// A função `start` é `unreachable`.
    pub trapping_start: bool,
}

impl Default for Module {
    fn default() -> Self {
        Self {
            mistyped_import: false,
            table: None,
            export_memory: true,
            ptr: Getter::Const(COUNTER),
            len: Getter::Const(8),
            data: None,
            trapping_start: false,
        }
    }
}

fn unsigned(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

fn signed(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let byte = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn name(out: &mut Vec<u8>, text: &str) {
    unsigned(out, text.len());
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, count: usize, items: &[u8]) {
    let mut body = Vec::new();
    unsigned(&mut body, count);
    body.extend_from_slice(items);
    out.push(id);
    unsigned(out, body.len());
    out.extend_from_slice(&body);
}

impl Module {
    /// Codifica o módulo no formato binário.
    pub fn wasm(&self) -> Vec<u8> {
        // (nome exportado, índice do tipo, instruções)
        let mut functions = vec![("run", 0u8, RUN.to_vec()), ("peek", 0, PEEK.to_vec())];
        for (export, getter) in [
            ("engine_state_ptr", self.ptr),
            ("engine_state_len", self.len),
        ] {
            match getter {
                Getter::Missing => {}
                Getter::Const(value) => {
                    let mut code = vec![0x41];
                    signed(&mut code, value);
                    functions.push((export, 1, code));
                }
                Getter::Trap => functions.push((export, 1, vec![0x00])),
                Getter::WrongType => functions.push((export, 0, vec![0x20, 0])),
            }
        }
        let imported = usize::from(self.mistyped_import);
        let defined = functions.len() + usize::from(self.trapping_start);
        let mut out = b"\0asm\x01\0\0\0".to_vec();

        // Tipos: 0 = (i32)->i32, 1 = ()->i32, 2 = ()->().
        section(
            &mut out,
            1,
            3,
            &[0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f, 0x60, 0, 0],
        );
        if self.mistyped_import {
            let mut items = Vec::new();
            name(&mut items, "engine_v1");
            name(&mut items, "abi_version");
            items.extend_from_slice(&[0x00, 0]);
            section(&mut out, 2, 1, &items);
        }
        let mut types: Vec<u8> = functions.iter().map(|function| function.1).collect();
        if self.trapping_start {
            types.push(2);
        }
        section(&mut out, 3, defined, &types);
        if let Some(elements) = self.table {
            let mut items = vec![0x70, 0x00];
            unsigned(&mut items, elements as usize);
            section(&mut out, 4, 1, &items);
        }
        section(&mut out, 5, 1, &[0x00, 1]);

        let mut items = Vec::new();
        for (index, (export, _, _)) in functions.iter().enumerate() {
            name(&mut items, export);
            items.push(0x00);
            unsigned(&mut items, imported + index);
        }
        if self.export_memory {
            name(&mut items, "memory");
            items.extend_from_slice(&[0x02, 0]);
        }
        let exports = functions.len() + usize::from(self.export_memory);
        section(&mut out, 7, exports, &items);

        if self.trapping_start {
            // A seção `start` não tem contagem: o corpo é só o índice.
            let mut index = Vec::new();
            unsigned(&mut index, imported + functions.len());
            out.push(8);
            unsigned(&mut out, index.len());
            out.extend_from_slice(&index);
        }

        let mut bodies: Vec<&[u8]> = functions.iter().map(|f| f.2.as_slice()).collect();
        if self.trapping_start {
            bodies.push(&[0x00]);
        }
        let mut items = Vec::new();
        for code in bodies {
            unsigned(&mut items, code.len() + 2);
            items.push(0); // sem variáveis locais
            items.extend_from_slice(code);
            items.push(0x0b);
        }
        section(&mut out, 10, defined, &items);

        if let Some((address, value)) = self.data {
            let mut items = vec![0x00, 0x41];
            signed(&mut items, address);
            items.extend_from_slice(&[0x0b, 4]);
            items.extend_from_slice(&value.to_le_bytes());
            section(&mut out, 11, 1, &items);
        }
        out
    }
}
