//! Bounded single-producer/single-consumer PCM ring.
use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
struct Inner { slots: Box<[UnsafeCell<f32>]>, mask: usize, head: AtomicUsize, tail: AtomicUsize, flush: AtomicUsize }
// SAFETY: one producer writes unpublished slots and one consumer reads published slots;
// Acquire/Release ordering prevents simultaneous access to each slot.
unsafe impl Sync for Inner {}
unsafe impl Send for Inner {}
pub struct Producer { inner: Arc<Inner> }
pub struct Consumer { inner: Arc<Inner>, seen_flush: usize }
pub fn bounded(capacity: usize) -> (Producer, Consumer) {
 let capacity=capacity.max(2).next_power_of_two();
 let slots=(0..capacity).map(|_|UnsafeCell::new(0.0)).collect::<Vec<_>>().into_boxed_slice();
 let inner=Arc::new(Inner{slots,mask:capacity-1,head:AtomicUsize::new(0),tail:AtomicUsize::new(0),flush:AtomicUsize::new(0)});
 (Producer{inner:Arc::clone(&inner)},Consumer{inner,seen_flush:0})
}
impl Producer {
 pub fn request_clear(&self){self.inner.flush.fetch_add(1,Ordering::Release);}
 pub fn push(&mut self,samples:&[f32])->usize{self.push_converted(samples,|sample|sample)}
 /// Convert and push directly into the ring without an intermediate allocation.
 pub fn push_interleaved_mono<T:Copy>(&mut self,samples:&[T],input_channels:usize,mut convert:impl FnMut(T)->f32)->usize{
  if input_channels==0{return 0;}
  let frames=samples.len()/input_channels;
  let head=self.inner.head.load(Ordering::Relaxed);let tail=self.inner.tail.load(Ordering::Acquire);
  let available=self.inner.slots.len().saturating_sub(head.wrapping_sub(tail));
  let count=frames.min(available);
  for frame_index in 0..count{
   let frame=&samples[frame_index*input_channels..(frame_index+1)*input_channels];
   let value=frame.iter().copied().map(&mut convert).sum::<f32>()/input_channels as f32;
   let value=if value.is_finite(){value.clamp(-1.0,1.0)}else{0.0};
   // SAFETY: this unique producer owns each slot until head is published.
   unsafe{*self.inner.slots[head.wrapping_add(frame_index)&self.inner.mask].get()=value;}
  }
  self.inner.head.store(head.wrapping_add(count),Ordering::Release);count
 }
 pub fn push_converted<T:Copy>(&mut self,samples:&[T],mut convert:impl FnMut(T)->f32)->usize{
  let head=self.inner.head.load(Ordering::Relaxed);let tail=self.inner.tail.load(Ordering::Acquire);
  let count=samples.len().min(self.inner.slots.len().saturating_sub(head.wrapping_sub(tail)));
  for(offset,sample)in samples[..count].iter().enumerate(){
   let sample=convert(*sample);let value=if sample.is_finite(){sample.clamp(-1.0,1.0)}else{0.0};
   // SAFETY: unique producer owns each slot until head is published.
   unsafe{*self.inner.slots[head.wrapping_add(offset)&self.inner.mask].get()=value;}
  }
  self.inner.head.store(head.wrapping_add(count),Ordering::Release);count
 }
}
impl Consumer {
 pub fn pop(&mut self,out:&mut[f32])->usize{self.pop_converted(out,|sample|sample,0.0)}
 /// Convert samples directly into the output format and fill an underrun with silence.
 pub fn pop_converted<T:Copy>(&mut self,out:&mut[T],mut convert:impl FnMut(f32)->T,silence:T)->usize{
  let requested=self.inner.flush.load(Ordering::Acquire);
  if requested!=self.seen_flush{let head=self.inner.head.load(Ordering::Acquire);self.inner.tail.store(head,Ordering::Release);self.seen_flush=requested;}
  let tail=self.inner.tail.load(Ordering::Relaxed);let head=self.inner.head.load(Ordering::Acquire);
  let count=out.len().min(head.wrapping_sub(tail));
  for(offset,target)in out[..count].iter_mut().enumerate(){
   // SAFETY: Acquire observed publication; producer cannot reuse until tail advances.
   *target=convert(unsafe{*self.inner.slots[tail.wrapping_add(offset)&self.inner.mask].get()});
  }
  out[count..].fill(silence);
  self.inner.tail.store(tail.wrapping_add(count),Ordering::Release);count
 }
 /// Discard samples currently published to the ring.
 ///
 /// Read the flush generation before taking the head snapshot. If the producer
 /// requests another clear concurrently, the generation remains observable by
 /// the next `pop` instead of being accidentally marked as already handled.
 pub fn clear(&mut self){let flush=self.inner.flush.load(Ordering::Acquire);let head=self.inner.head.load(Ordering::Acquire);self.inner.tail.store(head,Ordering::Release);self.seen_flush=flush;}
 pub fn len(&self)->usize{self.inner.head.load(Ordering::Acquire).wrapping_sub(self.inner.tail.load(Ordering::Acquire)).min(self.inner.slots.len())}
 pub fn is_empty(&self)->bool{self.len()==0}
}
#[cfg(test)] mod tests{
 use super::*;
 #[test]fn downmixes_multichannel_frames_directly_into_mono_ring(){
  let(mut p,mut c)=bounded(8);let input=[0.3f32,0.6,0.9,-1.0,0.0,1.0];
  assert_eq!(p.push_interleaved_mono(&input,3,|sample|sample),2);
  let mut output=[0.0;2];assert_eq!(c.pop(&mut output),2);
  assert!((output[0]-0.6).abs()<1e-6);assert!(output[1].abs()<1e-6);
 }
 #[test]fn preserves_order_and_drops_new_samples_when_full(){let(mut p,mut c)=bounded(4);assert_eq!(p.push(&[0.1,0.2,0.3,0.4,0.5]),4);let mut a=[0.0;2];assert_eq!(c.pop(&mut a),2);assert_eq!(a,[0.1,0.2]);assert_eq!(p.push(&[0.5,0.6]),2);let mut b=[0.0;4];assert_eq!(c.pop(&mut b),4);assert_eq!(b,[0.3,0.4,0.5,0.6]);}
 #[test]fn sanitizes_samples(){let(mut p,mut c)=bounded(4);p.push(&[f32::NAN,f32::INFINITY,-2.0,0.5]);let mut o=[0.0;4];assert_eq!(c.pop(&mut o),4);assert_eq!(o,[0.0,0.0,-1.0,0.5]);}
 #[test]fn clear_discards_queued_samples(){let(mut p,mut c)=bounded(8);p.push(&[0.1,0.2,0.3]);c.clear();assert!(c.is_empty());}
 #[test]fn producer_flush_is_applied_by_consumer(){let(mut p,mut c)=bounded(8);p.push(&[0.1,0.2,0.3]);p.request_clear();let mut o=[0.0;4];assert_eq!(c.pop(&mut o),0);assert!(c.is_empty());}
 #[test]fn consumer_clear_and_producer_flush_discard_pending_samples(){let(mut p,mut c)=bounded(8);p.push(&[0.1,0.2]);c.clear();assert!(c.is_empty());p.push(&[0.3]);p.request_clear();let mut o=[0.0;2];assert_eq!(c.pop(&mut o),0);assert!(c.is_empty());}
 #[test]fn format_conversion_works_without_intermediate_pcm_buffer(){
  let(mut producer,mut consumer)=bounded(8);
  assert_eq!(producer.push_converted(&[i16::MIN,0,i16::MAX],|sample|sample as f32/32768.0),3);
  let mut output=[0i16;3];
  assert_eq!(consumer.pop_converted(&mut output,|sample|if sample<=-1.0{i16::MIN}else if sample>=1.0{i16::MAX}else{(sample*32768.0).round() as i16},0),3);
  assert_eq!(output,[i16::MIN,0,i16::MAX]);
 }
 #[test]fn transfers_samples_between_threads_in_order(){let(mut p,mut c)=bounded(64);let w=std::thread::spawn(move||{for i in 0..2000{while p.push(&[(i as f32)/2000.0])==0{std::thread::yield_now();}}});let r=std::thread::spawn(move||{let mut v=Vec::with_capacity(2000);let mut one=[0.0];while v.len()<2000{if c.pop(&mut one)==1{v.push(one[0]);}else{std::thread::yield_now();}}v});w.join().unwrap();let v=r.join().unwrap();for(i,x)in v.into_iter().enumerate(){assert_eq!(x,(i as f32)/2000.0);}}
}