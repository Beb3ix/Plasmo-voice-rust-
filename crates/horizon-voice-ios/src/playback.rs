//! Per-source streaming PCM conversion for the native iOS playback route.
//!
//! Keep one converter per remote source. Sharing resampling phase between
//! sources causes timing artifacts and couples unrelated streams.
use horizon_voice_audio::{AudioError, PcmResampler};

pub struct VoicePlaybackResampler {
    resampler: PcmResampler,
    input_channels: usize,
    output_channels: usize,
}

impl VoicePlaybackResampler {
    pub fn new(input_rate:u32,input_channels:u8,output_rate:u32,output_channels:u8)->Result<Self,AudioError>{
        if !(1..=2).contains(&input_channels){return Err(AudioError::InvalidChannels(input_channels));}
        if !(1..=2).contains(&output_channels){return Err(AudioError::InvalidChannels(output_channels));}
        Ok(Self{
            resampler:PcmResampler::new_with_output_rate(input_rate,output_rate,output_channels)?,
            input_channels:usize::from(input_channels),
            output_channels:usize::from(output_channels),
        })
    }
    /// Convert one interleaved source frame. Retain this converter for later frames from the same source.
    pub fn process(&mut self,pcm:&[f32])->Result<Vec<f32>,AudioError>{
        if pcm.len()%self.input_channels!=0{return Err(AudioError::MalformedPcmLength(pcm.len()));}
        let mapped=match(self.input_channels,self.output_channels){
            (1,2)=>pcm.iter().flat_map(|sample|[*sample,*sample]).collect::<Vec<_>>(),
            (2,1)=>pcm.chunks_exact(2).map(|pair|(pair[0]+pair[1])*0.5).collect::<Vec<_>>(),
            _=>pcm.to_vec(),
        };
        self.resampler.process(&mapped)
    }
    pub fn input_channels(&self)->u8{self.input_channels as u8}
    pub fn output_channels(&self)->u8{self.output_channels as u8}
    pub fn input_sample_rate(&self)->u32{self.resampler.input_rate()}
    pub fn output_sample_rate(&self)->u32{self.resampler.output_rate()}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mono_to_stereo_keeps_phase_across_source_frames(){
        let mut c=VoicePlaybackResampler::new(48_000,1,48_000,2).unwrap();
        assert_eq!(c.process(&[0.0,1.0]).unwrap(),vec![0.0,0.0]);
        assert_eq!(c.process(&[2.0,3.0]).unwrap(),vec![1.0,1.0,2.0,2.0]);
        assert_eq!(c.process(&[4.0]).unwrap(),vec![3.0,3.0]);
    }
    #[test]
    fn stereo_to_mono_downmixes(){
        let mut c=VoicePlaybackResampler::new(48_000,2,48_000,1).unwrap();
        assert_eq!(c.process(&[0.5,-0.5,1.0,0.0]).unwrap(),vec![0.0]);
        assert_eq!(c.process(&[0.0,1.0]).unwrap(),vec![0.5,0.5]);
    }
    #[test]
    fn rejects_channel_misalignment_and_invalid_formats(){
        let mut c=VoicePlaybackResampler::new(48_000,2,44_100,1).unwrap();
        assert!(matches!(c.process(&[0.5]),Err(AudioError::MalformedPcmLength(1))));
        assert!(VoicePlaybackResampler::new(48_000,3,44_100,1).is_err());
        assert!(VoicePlaybackResampler::new(48_000,1,44_100,3).is_err());
    }
}
