//! Bounded single-producer/single-consumer PCM ring.
use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Inner { slots: Box<[UnsafeCell<f32>]>, mask: usize, head: AtomicUsize, tail: AtomicUsize }
// SAFETY: exactly one producer writes and one consumer reads; Acquire/Release publishes slots.
unsafe impl Sync for Inner {}
unsafe impl Send for Inner {}
pub struct Producer(Arc<Inner>);
pub struct Consumer(Arc<Inner>);

pub fn bounded(capacity: usize) -> (Producer, Consumer) {
    let capacity = capacity.max(2).next_power_of_two();
    let slots = (0..capacity).map(|_| UnsafeCell::new(0.0)).collect::<Vec<_>>().into_boxed_slice();
    let inner = Arc::new(Inner { slots, mask: capacity - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) });
    (Producer(Arc::clone(&inner)), Consumer(inner))
}
impl Producer {
    /// Push as many samples as fit; never waits or allocates.
    pub fn push(&mut self, samples: &[f32]) -> usize {
        let head = self.0.head.load(Ordering::Relaxed);
        let tail = self.0.tail.load(Ordering::Acquire);
        let count = samples.len().min(self.0.slots.len().saturating_sub(head.wrapping_sub(tail)));
        for (offset, value) in samples[..count].iter().enumerate() {
            let value = if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 };
            // SAFETY: unique producer owns this unpublished slot.
            unsafe { *self.0.slots[head.wrapping_add(offset) & self.0.mask].get() = value; }
        }
        self.0.head.store(head.wrapping_add(count), Ordering::Release);
        count
    }
}
impl Consumer {
    /// Read up to out.len() samples.
    pub fn pop(&mut self, out: &mut [f32]) -> usize {
        let tail = self.0.tail.load(Ordering::Relaxed);
        let head = self.0.head.load(Ordering::Acquire);
        let count = out.len().min(head.wrapping_sub(tail));
        for (offset, target) in out[..count].iter_mut().enumerate() {
            // SAFETY: Acquire observed published data; producer cannot reuse before tail advances.
            *target = unsafe { *self.0.slots[tail.wrapping_add(offset) & self.0.mask].get() };
        }
        self.0.tail.store(tail.wrapping_add(count), Ordering::Release);
        count
    }
    pub fn clear(&mut self) { let head = self.0.head.load(Ordering::Acquire); self.0.tail.store(head, Ordering::Release); }
    pub fn len(&self) -> usize {
        self.0.head.load(Ordering::Acquire).wrapping_sub(self.0.tail.load(Ordering::Acquire)).min(self.0.slots.len())
    }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn preserves_order_and_drops_new_samples_when_full() {
        let (mut p, mut c) = bounded(4);
        assert_eq!(p.push(&[0.1,0.2,0.3,0.4,0.5]),4);
        let mut a=[0.0;2]; assert_eq!(c.pop(&mut a),2); assert_eq!(a,[0.1,0.2]);
        assert_eq!(p.push(&[0.5,0.6]),2);
        let mut b=[0.0;4]; assert_eq!(c.pop(&mut b),4); assert_eq!(b,[0.3,0.4,0.5,0.6]);
    }
    #[test] fn sanitizes_samples() {
        let (mut p,mut c)=bounded(4); p.push(&[f32::NAN,f32::INFINITY,-2.0,0.5]);
        let mut out=[0.0;4]; assert_eq!(c.pop(&mut out),4); assert_eq!(out,[0.0,0.0,-1.0,0.5]);
    }
    #[test] fn clear_discards_queued_samples() {
        let (mut p,mut c)=bounded(8); p.push(&[1.0,2.0]); c.clear(); assert!(c.is_empty());
    }
    #[test] fn transfers_between_threads() {
        let (mut p,mut c)=bounded(64);
        let writer=std::thread::spawn(move||{for i in 0..2000 {while p.push(&[(i as f32)/2000.0])==0 {std::thread::yield_now();}}});
        let reader=std::thread::spawn(move||{let mut values=Vec::new();let mut one=[0.0];while values.len()<2000 {if c.pop(&mut one)==1 {values.push(one[0]);}else{std::thread::yield_now();}}values});
        writer.join().unwrap(); let values=reader.join().unwrap();
        for (i,v) in values.into_iter().enumerate(){assert_eq!(v,(i as f32)/2000.0);}
    }
}
