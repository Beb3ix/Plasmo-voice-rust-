//! iOS CoreAudio streams backed by lock-free bounded PCM rings.
//! Sample format conversion follows the original Earshot adapter (F32/I16/U16/I32)
//! but is performed directly in the ring callback without allocating a scratch buffer.
use crate::ring::{self, Consumer, Producer};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream};
const QUEUE_DIVISOR: usize = 4; // ~250 ms; actual allocation rounds to a power of two.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat { pub sample_rate:u32, pub channels:u16 }
#[derive(Debug)]
pub enum VoiceAudioError { NoInputDevice, NoOutputDevice, UnsupportedInputFormat(SampleFormat), UnsupportedOutputFormat(SampleFormat), Device(String), Stream(String) }
impl std::fmt::Display for VoiceAudioError {
 fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{match self{
  Self::NoInputDevice=>f.write_str("iOS did not expose a microphone input device"),
  Self::NoOutputDevice=>f.write_str("iOS did not expose an audio output device"),
  Self::UnsupportedInputFormat(v)=>write!(f,"unsupported iOS microphone sample format: {v:?}"),
  Self::UnsupportedOutputFormat(v)=>write!(f,"unsupported iOS speaker sample format: {v:?}"),
  Self::Device(v)|Self::Stream(v)=>f.write_str(v)
 }}
}
impl std::error::Error for VoiceAudioError {}
pub struct VoiceAudio { input:Stream, output:Stream, capture:Consumer, playback:Producer, input_format:AudioFormat, output_format:AudioFormat }

impl VoiceAudio {
 pub fn open()->Result<Self,VoiceAudioError>{
  let host=cpal::default_host();
  let input_device=host.default_input_device().ok_or(VoiceAudioError::NoInputDevice)?;
  let output_device=host.default_output_device().ok_or(VoiceAudioError::NoOutputDevice)?;
  let input_supported=input_device.default_input_config().map_err(|e|VoiceAudioError::Device(e.to_string()))?;
  let output_supported=output_device.default_output_config().map_err(|e|VoiceAudioError::Device(e.to_string()))?;
  let device_input_channels=usize::from(input_supported.channels());
  if device_input_channels==0{return Err(VoiceAudioError::Device("iOS returned a zero-channel microphone format".into()));}
  if !(1..=2).contains(&output_supported.channels()){return Err(VoiceAudioError::Device("iOS voice output currently supports mono/stereo routes only".into()));}
  // Earshot capture downmixes all device input layouts to mono before resampling.
  let input_format=AudioFormat{sample_rate:input_supported.sample_rate().0,channels:1};
  let output_format=AudioFormat{sample_rate:output_supported.sample_rate().0,channels:output_supported.channels()};
  if input_format.sample_rate==0||input_format.channels==0||output_format.sample_rate==0||output_format.channels==0{return Err(VoiceAudioError::Device("iOS returned an invalid audio format".into()));}
  let (capture_writer,capture)=ring::bounded(input_format.sample_rate as usize/QUEUE_DIVISOR);
  let input=match input_supported.sample_format(){
   SampleFormat::F32=>build_input::<f32>(&input_device,&input_supported.config(),capture_writer,device_input_channels),
   SampleFormat::I16=>build_input::<i16>(&input_device,&input_supported.config(),capture_writer,device_input_channels),
   SampleFormat::U16=>build_input::<u16>(&input_device,&input_supported.config(),capture_writer,device_input_channels),
   SampleFormat::I32=>build_input::<i32>(&input_device,&input_supported.config(),capture_writer,device_input_channels),
   other=>return Err(VoiceAudioError::UnsupportedInputFormat(other))
  }.map_err(VoiceAudioError::Stream)?;
  // Playback owns a distinct SPSC queue and callback endpoint.
  let (playback,playback_reader)=ring::bounded(output_format.sample_rate as usize*output_format.channels as usize/QUEUE_DIVISOR);
  let output=match output_supported.sample_format(){
   SampleFormat::F32=>build_output::<f32>(&output_device,&output_supported.config(),playback_reader),
   SampleFormat::I16=>build_output::<i16>(&output_device,&output_supported.config(),playback_reader),
   SampleFormat::U16=>build_output::<u16>(&output_device,&output_supported.config(),playback_reader),
   SampleFormat::I32=>build_output::<i32>(&output_device,&output_supported.config(),playback_reader),
   other=>return Err(VoiceAudioError::UnsupportedOutputFormat(other))
  }.map_err(VoiceAudioError::Stream)?;
  input.play().map_err(|e|VoiceAudioError::Stream(e.to_string()))?;
  output.play().map_err(|e|VoiceAudioError::Stream(e.to_string()))?;
  Ok(Self{input,output,capture,playback,input_format,output_format})
 }
 pub fn input_format(&self)->AudioFormat{self.input_format}
 pub fn output_format(&self)->AudioFormat{self.output_format}
 pub fn read_capture(&mut self,max_samples:usize)->Vec<f32>{
  let count=max_samples.min(self.capture.len());let mut output=vec![0.0;count];let read=self.capture.pop(&mut output);output.truncate(read);output
 }
 pub fn queue_playback(&mut self,samples:&[f32]){let _=self.playback.push(samples);}
 pub fn clear_playback(&mut self){self.playback.request_clear();}
 pub fn is_open(&self)->bool{let _=(&self.input,&self.output);true}
}

fn build_input<T>(device:&cpal::Device,config:&cpal::StreamConfig,mut writer:Producer,input_channels:usize)->Result<Stream,String>
where T:SizedSample+Sample, f32:FromSample<T> {
 device.build_input_stream(config,move|data:&[T],_|{let _=writer.push_interleaved_mono(data,input_channels,|sample|f32::from_sample_(sample));},|e|eprintln!("TAD Voice iOS microphone error: {e}"),None).map_err(|e|e.to_string())
}
fn build_output<T>(device:&cpal::Device,config:&cpal::StreamConfig,mut reader:Consumer)->Result<Stream,String>
where T:SizedSample+Sample+FromSample<f32> {
 device.build_output_stream(config,move|data:&mut[T],_|{let _=reader.pop_converted(data,T::from_sample_,T::EQUILIBRIUM);},|e|eprintln!("TAD Voice iOS speaker error: {e}"),None).map_err(|e|e.to_string())
}
