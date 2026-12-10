//! Portable pipeline hints, deliberately without game code or opaque payloads.
use super::*;

const HEADER: &[u8] = b"VICTORY-PIPELINE-SEED 1\n";
const EARLY: &str = "early-pipelines.txt";
const SAMPLERS: &str = "static-samplers.txt";

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "Invalid or unsupported Victory pipeline seed") }

pub struct Recipe {
    record: Vec<u8>,
    pub shaders: Vec<(u8, [u8; 32])>,
}

impl Recipe {
    fn checked(entry: &[u8]) -> Option<Self> {
        let (key, rest) = entry.split_first_chunk::<16>()?;
        let (&count, mut rest) = rest.split_first()?;
        if count == 0 || usize::from(count) > STAGES.len() { return None; }
        let mut shaders = Vec::new();
        for _ in 0..count {
            let (head, tail) = rest.split_first_chunk::<33>()?;
            STAGES.get(usize::from(head[0]))?;
            shaders.push((head[0], head[1..].try_into().ok()?));
            rest = tail;
        }
        let (&graphics, state) = rest.split_first()?;
        let mut record = key.to_vec();
        record.push(count);
        for (stage, hash) in &shaders { record.push(*stage); record.extend(hash); }
        record.push(graphics);
        match graphics {
            0 if state.is_empty() => {},
            1 => {
                let g = GraphicsState::get(state)?;
                if g.targets.NumRenderTargets > 8 || g.names.iter().any(|n| !matches!(n.as_bytes(), b"POSITION" | b"COLOR" | b"TEXCOORD" | b"NORMAL" | b"TANGENT" | b"BINORMAL" | b"BLENDWEIGHT" | b"BLENDINDICES" | b"PSIZE")) { return None; }
                g.put(&mut record);
            }
            _ => return None,
        }
        // Reject record versions/extensions we cannot account for, including trailing bytes.
        (record == entry).then_some(Self { record, shaders })
    }

    fn key(&self) -> String { self.record[..16].iter().map(|b| format!("{b:02x}")).collect() }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&(self.record.len() as u32).to_le_bytes())?;
        out.write_all(&self.record)
    }
}

pub struct Seed {
    pub image: [u8; 32],
    pub recipes: Vec<(Recipe, bool)>,
    samplers: Vec<[u32; 10]>,
}

impl Seed {
    pub fn capture(dir: &Path, image: [u8; 32]) -> io::Result<(Self, usize)> {
        let early = fileread(dir, EARLY)?;
        let slow = fileread(dir, "slow-pipelines.txt")?;
        let priority: HashSet<_> = early.lines().chain(slow.lines().filter_map(|l| l.split_ascii_whitespace().next())).collect();
        let mut recipes = Vec::new();
        let mut skipped = 0;
        let mut seen = HashSet::new();
        walk_pipelines(dir, |_, bytes| match Recipe::checked(bytes) {
            Some(r) => { let key = r.key(); if seen.insert(key.clone()) { recipes.push((r, priority.contains(key.as_str()))); } }
            None => skipped += 1,
        })?;
        let mut samplers = Vec::new();
        let mut known = HashSet::new();
        for words in fileread(dir, SAMPLERS)?.lines().filter_map(super::super::samplers::parse) {
            if known.insert(words) { samplers.push(words); }
        }
        Ok((Self { image, recipes, samplers }, skipped))
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(HEADER)?;
        out.write_all(&self.image)?;
        for words in &self.samplers {
            out.write_all(&[2])?;
            for w in words { out.write_all(&w.to_le_bytes())?; }
        }
        for (recipe, early) in &self.recipes {
            out.write_all(&[u8::from(*early)])?;
            recipe.write(out)?;
        }
        out.write_all(&[255])
    }

    pub fn read(mut input: impl Read) -> io::Result<Self> {
        let mut header = [0; HEADER.len()];
        input.read_exact(&mut header)?;
        if header != HEADER { return Err(invalid()); }
        let mut image = [0; 32];
        input.read_exact(&mut image)?;
        let mut recipes = Vec::new();
        let mut samplers = Vec::new();
        let mut seen = HashSet::new();
        let mut sampler_seen = HashSet::new();
        loop {
            let mut tag = [0];
            input.read_exact(&mut tag)?;
            match tag[0] {
                255 => break,
                2 => {
                    let mut words = [0; 10];
                    for word in &mut words { *word = read_word(&mut input)?; }
                    if !sampler_seen.insert(words) { return Err(invalid()); }
                    samplers.push(words);
                }
                tag @ (0 | 1) => {
                    // Maximum possible record for this format, with 255 input elements
                    // (one length byte, up to 255 name bytes and six words each).
                    const MAX_RECORD: usize = 16 + 1 + 8*33 + 1 + 1024 + 255*(1+255+24);
                    let size = read_word(&mut input)? as usize;
                    if size > MAX_RECORD { return Err(invalid()); }
                    let mut bytes = vec![0; size];
                    input.read_exact(&mut bytes)?;
                    let recipe = Recipe::checked(&bytes).ok_or_else(invalid)?;
                    if !seen.insert(recipe.key()) { return Err(invalid()); }
                    recipes.push((recipe, tag == 1));
                }
                _ => return Err(invalid()),
            }
        }
        if input.read(&mut [0])? != 0 || recipes.is_empty() { return Err(invalid()); }
        Ok(Self { image, recipes, samplers })
    }

    pub fn write_resolved(&self, dir: &Path, found: &HashSet<[u8; 32]>) -> io::Result<usize> {
        let mut book = BufWriter::new(std::fs::File::create(dir.join(PIPELINES))?);
        let mut early_out = BufWriter::new(std::fs::File::create(dir.join(EARLY))?);
        let mut samplers = BufWriter::new(std::fs::File::create(dir.join(SAMPLERS))?);
        for words in &self.samplers { writeln!(samplers, "{}", super::super::samplers::line(words))?; }
        let mut ready = 0;
        for (r, early) in &self.recipes {
            if !r.shaders.iter().all(|(_, hash)| found.contains(hash)) { continue; }
            r.write(&mut book)?;
            if *early { writeln!(early_out, "{}", r.key())?; }
            ready += 1;
        }
        book.flush()?;
        early_out.flush()?;
        samplers.flush()?;
        Ok(ready)
    }
}

fn read_word(input: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4]; input.read_exact(&mut b)?; Ok(u32::from_le_bytes(b))
}

fn fileread(dir: &Path, name: &str) -> io::Result<String> {
    match std::fs::read_to_string(dir.join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}
