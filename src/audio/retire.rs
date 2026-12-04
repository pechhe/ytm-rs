//! Rodio reports a player empty before it drops the source. Keep source destruction
//! (including closing stream readers and releasing their buffers) on the engine thread.

use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;

use rodio::Source;

#[derive(Default)]
pub(super) struct RetiredSources(Vec<Box<dyn Retired>>);

impl RetiredSources {
    pub(super) fn wrap<S: Source + Send + 'static>(
        &mut self,
        source: S,
    ) -> impl Source + Send + 'static {
        let slot = NonNull::from(Box::leak(Box::new(AtomicPtr::new(ptr::null_mut()))));
        self.0.push(Box::new(Retirement(slot)));
        RenderSource {
            source: Some(Box::new(source)),
            slot,
        }
    }

    pub(super) fn collect(&mut self) {
        self.0.retain(|r| !r.ready());
    }
}

trait Retired {
    fn ready(&self) -> bool;
}

struct Retirement<S>(NonNull<AtomicPtr<S>>);

impl<S> Retired for Retirement<S> {
    fn ready(&self) -> bool {
        // SAFETY: this is the owning handle for the slot, until Drop frees it.
        !unsafe { self.0.as_ref() }.load(Ordering::Acquire).is_null()
    }
}

impl<S> Drop for Retirement<S> {
    fn drop(&mut self) {
        // Normally collect has already seen the store. At engine shutdown the
        // output is dropped first; a detached speaker can still be returning it.
        // Wait off callback rather than freeing the slot while it is in use.
        while !self.ready() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: the renderer handed over the Box and will no longer touch the
        // slot. Each pointer came from a Box and this is its only reclamation.
        unsafe {
            let slot = Box::from_raw(self.0.as_ptr());
            drop(Box::from_raw(slot.into_inner()));
        }
    }
}

struct RenderSource<S> {
    source: Option<Box<S>>,
    slot: NonNull<AtomicPtr<S>>,
}

// SAFETY: the Box moves with the renderer, and the only shared access to the
// slot is atomic. The engine cannot free the slot until the renderer's store.
unsafe impl<S: Send> Send for RenderSource<S> {}

impl<S> Drop for RenderSource<S> {
    fn drop(&mut self) {
        let source = Box::into_raw(self.source.take().unwrap());
        // SAFETY: the slot is live until this last access publishes the Box.
        unsafe { self.slot.as_ref() }.store(source, Ordering::Release);
    }
}

impl<S: Source> Iterator for RenderSource<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        self.source.as_mut().unwrap().next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.source.as_ref().unwrap().size_hint()
    }
}

impl<S: Source> Source for RenderSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.source.as_ref().unwrap().current_span_len()
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.source.as_ref().unwrap().channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.source.as_ref().unwrap().sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.source.as_ref().unwrap().total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.source.as_mut().unwrap().try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::{Receiver, Sender, bounded};
    use std::sync::Arc;
    use std::thread::{self, ThreadId};

    struct Buffer(Sender<ThreadId>);

    impl Drop for Buffer {
        fn drop(&mut self) {
            let _ = self.0.send(thread::current().id());
        }
    }

    struct Eof {
        _buffer: Arc<Buffer>,
        next: Option<f32>,
        ended: bool,
        waiting: std::cell::Cell<bool>,
        between_empty_and_drop: Sender<()>,
        resume: Receiver<()>,
    }

    impl Iterator for Eof {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            let next = self.next.take();
            self.ended = next.is_none();
            next
        }
    }

    impl Source for Eof {
        fn channels(&self) -> rodio::ChannelCount {
            if self.ended && !self.waiting.replace(true) {
                // The real Rodio queue asks for channels after Done::next
                // marks the source empty, to see if it needs frame padding.
                self.between_empty_and_drop.send(()).unwrap();
                self.resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            rodio::nz!(1)
        }

        fn sample_rate(&self) -> rodio::SampleRate {
            rodio::nz!(8_000)
        }
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn rodio_empty_does_not_let_the_callback_free_the_buffer() {
        let mut retired = RetiredSources::default();
        let (player, mut out) = rodio::Player::new();
        let (dropped, observed) = bounded(1);
        let buffer = Arc::new(Buffer(dropped));
        let (between_empty_and_drop, empty) = bounded(1);
        let (resume, resumed) = bounded(1);
        let source = Eof {
            _buffer: buffer.clone(),
            next: Some(0.25),
            ended: false,
            waiting: std::cell::Cell::new(false),
            between_empty_and_drop,
            resume: resumed,
        };
        player.append(retired.wrap(source));
        let callback = thread::spawn(move || {
            assert_eq!(out.next(), Some(0.25));
            out.next();
        });
        empty.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(player.empty());
        // Losing the engine's ordinary reference at EOF is safe even though
        // Rodio still holds the source. The retirements keep its ownership.
        drop(buffer);
        retired.collect();
        resume.send(()).unwrap();
        callback.join().unwrap();
        assert!(
            observed.is_empty(),
            "the render thread destroyed the buffer"
        );
        retired.collect();
        assert_eq!(observed.try_recv().unwrap(), thread::current().id());
    }
}
