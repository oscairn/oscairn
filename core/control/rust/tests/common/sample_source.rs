// SPDX-License-Identifier: AGPL-3.0-or-later
// Samples made from synthetic audio by the samplepack tool: included by sample_packs.rs and install_memory.rs.

struct Sample {
    pcm: Vec<i16>,
    channels: usize,
    id: String,
    pack: PathBuf,
}

fn hex(id: &[u8]) -> String {
    id.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Audio unlike any other `seed`'s: a tone and some noise.
fn audio(seed: u32, frames: usize, channels: usize) -> Vec<i16> {
    let mut noise = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..frames * channels)
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let tone = (9000.0 * ((i / channels) as f64 * (0.01 + 0.003 * f64::from(seed))).sin()).round() as i32;
            (tone + (noise >> 24) as i32 - 128) as i16
        })
        .collect()
}

/// A one-record pack in `folder` by the samplepack tool, named by the sample's id.
fn make(cli: &str, folder: &Path, seed: u32, frames: usize, channels: usize) -> Sample {
    let pcm = audio(seed, frames, channels);
    let id = hex(&samplepack::id::sample_id(44_100, channels as u8, &pcm));
    fs::create_dir_all(folder).unwrap();
    let wav = folder.join(format!("{id}.wav"));
    let data: Vec<u8> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&(44_100 * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels as u16 * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    fs::write(&wav, out).unwrap();
    let pack = folder.join(format!("{id}.osp"));
    assert!(Command::new(cli).args(["pack", "-o"]).arg(&pack).arg(&wav).output().unwrap().status.success(), "samplepack pack");
    fs::remove_file(wav).unwrap();
    Sample { pcm, channels, id, pack }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).unwrap();
        }
    }
}

