//! Montador mínimo de módulos WASM binários para os testes.
//!
//! Evita a dependência `wat`. Cada corpo traz ao lado o WAT equivalente.

/// `global.get 0; local.get 0; i32.add; global.set 0; global.get 0`
pub const ACCUMULATE: &[u8] = &[0x23, 0, 0x20, 0, 0x6a, 0x24, 0, 0x23, 0];
/// Argumento zero lê o global; outro valor acumula e então `unreachable`:
/// `local.get 0; if; (acumula); unreachable; end; global.get 0`
pub const WRITE_THEN_TRAP: &[u8] = &[
    0x20, 0, 0x04, 0x40, 0x23, 0, 0x20, 0, 0x6a, 0x24, 0, 0x00, 0x0b, 0x23, 0,
];
/// `unreachable`
pub const UNREACHABLE: &[u8] = &[0x00];
/// `loop br 0 end; i32.const 0`
pub const SPIN: &[u8] = &[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00];
/// `local.get 0; memory.grow`
pub const GROW: &[u8] = &[0x20, 0, 0x40, 0x00];
/// `call 0` (o primeiro import).
pub const CALL_IMPORT: &[u8] = &[0x10, 0x00];

/// Descrição do módulo. Sempre exporta `run: (i32) -> i32` e declara um
/// global `i32` mutável iniciado em zero.
pub struct Guest {
    /// Imports de função `() -> i32`: `(namespace, nome)`.
    pub imports: &'static [(&'static str, &'static str)],
    /// Páginas iniciais de 64 KiB, se houver memória.
    pub pages: Option<u32>,
    /// Instruções de `run`, sem o `end` final.
    pub run: &'static [u8],
    /// Instruções de uma função `start` sem resultado.
    pub start: Option<&'static [u8]>,
}

impl Default for Guest {
    fn default() -> Self {
        Self {
            imports: &[],
            pages: None,
            run: ACCUMULATE,
            start: None,
        }
    }
}

fn leb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn len(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn name(out: &mut Vec<u8>, text: &str) {
    leb(out, len(text.len()));
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    leb(out, len(body.len()));
    out.extend_from_slice(body);
}

impl Guest {
    /// Codifica o módulo no formato binário.
    pub fn wasm(&self) -> Vec<u8> {
        let imported = len(self.imports.len());
        let locals = if self.start.is_some() { 2 } else { 1 };
        let mut out = b"\0asm\x01\0\0\0".to_vec();

        // Tipos: 0 = (i32)->i32, 1 = ()->i32, 2 = ()->().
        section(
            &mut out,
            1,
            &[3, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f, 0x60, 0, 0],
        );

        let mut body = Vec::new();
        leb(&mut body, imported);
        for (module, field) in self.imports {
            name(&mut body, module);
            name(&mut body, field);
            body.extend_from_slice(&[0x00, 1]);
        }
        section(&mut out, 2, &body);

        let mut body = vec![locals, 0];
        if self.start.is_some() {
            body.push(2);
        }
        section(&mut out, 3, &body);

        if let Some(pages) = self.pages {
            let mut body = vec![1, 0x00];
            leb(&mut body, pages);
            section(&mut out, 5, &body);
        }

        // (global (mut i32) (i32.const 0))
        section(&mut out, 6, &[1, 0x7f, 0x01, 0x41, 0, 0x0b]);

        let mut body = vec![1];
        name(&mut body, "run");
        body.push(0x00);
        leb(&mut body, imported);
        section(&mut out, 7, &body);

        if self.start.is_some() {
            let mut body = Vec::new();
            leb(&mut body, imported + 1);
            section(&mut out, 8, &body);
        }

        let mut body = vec![locals];
        for code in std::iter::once(self.run).chain(self.start) {
            leb(&mut body, len(code.len() + 2));
            body.push(0); // sem variáveis locais
            body.extend_from_slice(code);
            body.push(0x0b);
        }
        section(&mut out, 10, &body);
        out
    }
}
