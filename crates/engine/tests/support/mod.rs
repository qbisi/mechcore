//! Capture a stream for tests that inject invalid terminal facts or inspect individual ticks.
use mechcore_frame::{FrameHeader, FrameSink, Identities, Result, Settlement, TickFrame};
use std::ops::ControlFlow;

#[derive(Default)]
pub struct Capture {
    header: Option<FrameHeader>,
    frames: Vec<TickFrame>,
}
impl FrameSink for Capture {
    type Output = (FrameHeader, Vec<TickFrame>, Identities, Settlement);
    fn on_start(&mut self, header: &FrameHeader) -> Result<()> {
        self.header = Some(header.clone());
        Ok(())
    }
    fn on_tick(&mut self, frame: &TickFrame) -> Result<ControlFlow<()>> {
        self.frames.push(frame.clone());
        Ok(ControlFlow::Continue(()))
    }
    fn on_finish(self, ids: &Identities, settlement: &Settlement) -> Result<Self::Output> {
        Ok((
            self.header.unwrap(),
            self.frames,
            ids.clone(),
            settlement.clone(),
        ))
    }
}
