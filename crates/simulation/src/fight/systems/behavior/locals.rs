//! Compact persistent storage. No name resolution, allocation or dynamic typing during dispatch.
use super::NATIVE_LOGIC_DELTA_Q32;
use mechcore_modpack::behaviors::{Arithmetic, LocalType, Operand};

#[derive(Debug, Clone)]
pub(in crate::fight) enum Locals {
    Inline([i64; 3]),
    Heap(Box<[i64]>),
}

impl Locals {
    pub(in crate::fight) fn new(count: usize) -> Self {
        if count <= 3 {
            Self::Inline([0; 3])
        } else {
            Self::Heap(vec![0; count].into_boxed_slice())
        }
    }
    pub(super) fn clear(&mut self) {
        self.values_mut().fill(0);
    }
    fn values_mut(&mut self) -> &mut [i64] {
        match self {
            Self::Inline(v) => v,
            Self::Heap(v) => v,
        }
    }
    pub(in crate::fight) fn get(&self, index: usize) -> i64 {
        match self {
            Self::Inline(v) => v[index],
            Self::Heap(v) => v[index],
        }
    }
    pub(in crate::fight) fn assign(&mut self, index: usize, value: &Operand) {
        let n = self.eval(value);
        self.values_mut()[index] = n;
    }
    pub(in crate::fight) fn eval(&self, e: &Operand) -> i64 {
        match e {
            Operand::Constant(v) => *v,
            Operand::Slot(i) => self.get(*i),
            Operand::Next(i) => self.get(*i).saturating_add(NATIVE_LOGIC_DELTA_Q32),
            Operand::Steps(v) => i64::from(
                i32::try_from(crate::fight::math::seconds_q32_to_steps(self.eval(v)))
                    .unwrap_or(i32::MAX),
            ),
            Operand::Binary(op, ty, left, right) => {
                let (a, b) = (self.eval(left), self.eval(right));
                let n = match op {
                    Arithmetic::Add => a.saturating_add(b),
                    Arithmetic::Sub => a.saturating_sub(b),
                    Arithmetic::Mul => a.saturating_mul(b),
                };
                if *ty == LocalType::Integer {
                    n.clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                } else {
                    n
                }
            }
        }
    }
}
