use std::collections::HashMap;
mod util;
/// A thing.
#[derive(Debug)]
pub struct Thing { x: u32 }
impl<T> Display for Wrapper<T> {
    fn fmt(&self) -> u32 {
        self.x
    }
}
pub trait Doer { fn go(&self); }
const MAX: u32 = 4;
