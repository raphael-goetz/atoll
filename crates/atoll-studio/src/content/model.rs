//! Browser-side model loading. The same importer, baker and rig graph as the
//! pack compiler and the server turn a `.bbmodel` or a Java model JSON into
//! triangles in blocks.

use std::collections::{BTreeMap, BTreeSet};

use atoll_model::{
    AssetHash, BakeProfile, BakedRig, DiagnosticCode, Direction, ElementRotation, ImportError,
    ImportedModel, JavaModelError, Model, Resolution, Texture, TextureSource, bake, import_bbmodel,
    import_java_model,
    rig::{Affine, LocalPose, Motion, Rig, Sampler},
};

/// Decoded RGBA pixels of one embedded texture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// One textured triangle in world space, in blocks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Triangle {
    pub positions: [[f64; 3]; 3],
    /// Normalized sprite coordinates, V down.
    pub uvs: [[f64; 2]; 3],
    /// Index into [Loaded::images], absent for an unresolved texture.
    pub image: Option<usize>,
    /// Manifest node that owns the geometry.
    pub node: usize,
}

/// One finding to show next to the upload, with the source pointer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Finding {
    pub severity: &'static str,
    pub path: String,
    pub message: String,
}

/// An imported and baked rig, ready to pose and draw.
pub(crate) struct Loaded {
    pub import: ImportedModel,
    pub baked: BakedRig,
    pub rig: Rig,
    pub images: Vec<Image>,
    pub hashes: BTreeMap<AssetHash, usize>,
    /// BLAKE3 of the uploaded file, comparable with a definition's `model.hash`.
    pub digest: String,
    /// Findings about the textures of a Blockbench project.
    notes: Vec<Finding>,
    /// The original file, kept to store it in the asset library.
    pub bytes: std::rc::Rc<Vec<u8>>,
}

impl std::fmt::Debug for Loaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loaded")
            .field("digest", &self.digest)
            .finish()
    }
}

/// A rejected upload. The findings point into the original file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rejected {
    pub summary: String,
    pub findings: Vec<Finding>,
}

fn code_message(code: atoll_model::DiagnosticCode) -> &'static str {
    use atoll_model::DiagnosticCode as C;
    match code {
        C::UnsupportedMesh => "Polygon meshes are not supported. Convert them to cubes.",
        C::UnsupportedTextureMesh => "Texture meshes are not supported.",
        C::UnsupportedElement => "Only cubes and locators are supported.",
        C::CubeOutOfBounds => "The cube leaves the item element bounds and is scaled down.",
        C::UnsupportedRotationAngle => "The 1.21.4 target allows only multiples of 22.5 degrees.",
        C::MultiAxisRotation => "The 1.21.4 target allows one rotated axis per cube.",
        C::TooManyBones => "The rig exceeds the bone budget of 256.",
        C::MissingTexture => "A texture is missing or a face has no valid texture slot.",
        C::UnusedGroup => "A group outside the outliner is ignored.",
    }
}

fn rejected(error: &ImportError, bytes: &[u8]) -> Rejected {
    Rejected {
        summary: error.describe(bytes),
        findings: match error {
            ImportError::Unsupported(report) => report
                .diagnostics
                .iter()
                .map(|d| Finding {
                    severity: "error",
                    path: d.path.clone(),
                    message: code_message(d.code).into(),
                })
                .collect(),
            ImportError::Invalid { path, reason } => vec![Finding {
                severity: "error",
                path: path.clone(),
                message: capitalize(reason),
            }],
            ImportError::Json { .. } => Vec::new(),
        },
    }
}

fn java_rejected(error: &JavaModelError, bytes: &[u8]) -> Rejected {
    match error {
        JavaModelError::Invalid(error) => rejected(error, bytes),
        JavaModelError::Parent(_) => Rejected {
            summary: format!("{error}."),
            findings: Vec::new(),
        },
    }
}

/// Resource names of the textures that a Java model draws.
pub(crate) fn java_textures(
    bytes: &[u8],
    bound: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>, Rejected> {
    let import =
        import_java_model(bytes, bound, |_| None).map_err(|error| java_rejected(&error, bytes))?;
    Ok(import.model.textures.into_iter().map(|t| t.name).collect())
}

/// What the asset library has for a Blockbench project.
#[derive(Default)]
pub(crate) struct Library {
    /// Images by place in the project's texture table.
    pub textures: BTreeMap<usize, (AssetHash, Image)>,
    /// Problems with the textures that the definition binds.
    pub findings: Vec<Finding>,
}

/// Import a project and hand out the images it contains.
fn embedded(
    bytes: &[u8],
    mut found: impl FnMut(AssetHash, Image),
) -> Result<ImportedModel, Rejected> {
    import_bbmodel(bytes, |source| {
        let TextureSource::Embedded(png) = source else {
            return None;
        };
        let hash: AssetHash = blake3::hash(png).to_hex().as_str().parse().ok()?;
        found(hash.clone(), decode_png(png)?);
        Some(hash)
    })
    .map_err(|error| rejected(&error, bytes))
}

/// The texture table of a project. A texture without a hash is not embedded.
pub(crate) fn project_textures(bytes: &[u8]) -> Result<Vec<Texture>, Rejected> {
    Ok(embedded(bytes, |_, _| {})?.model.textures)
}

impl Loaded {
    /// Import, bake for the pinned target and build the rig graph. A local
    /// file has no textures but its own.
    pub(crate) fn from_bbmodel(bytes: &[u8]) -> Result<Self, Rejected> {
        Self::from_project(bytes, None)
    }

    /// Import a project with the textures that the library has for it. A
    /// texture without an image is drawn as a checkerboard.
    pub(crate) fn from_project(bytes: &[u8], library: Option<&Library>) -> Result<Self, Rejected> {
        let mut images = Vec::new();
        let mut hashes = BTreeMap::new();
        let mut import = embedded(bytes, |hash, image| {
            hashes.entry(hash).or_insert_with(|| {
                images.push(image);
                images.len() - 1
            });
        })?;
        let cubes = import.model.bones.iter().flat_map(|bone| &bone.cubes);
        let faces = cubes.flat_map(|cube| cube.faces.values());
        let used: BTreeSet<usize> = faces.filter_map(|face| face.texture).collect();
        let mut notes = library.map_or_else(Vec::new, |library| library.findings.clone());
        let mut drawn = import.model.clone();
        let textures = import.model.textures.iter_mut().zip(&mut drawn.textures);
        for (index, (texture, drawn)) in textures.enumerate() {
            if let Some((hash, image)) = library.and_then(|l| l.textures.get(&index)) {
                hashes.entry(hash.clone()).or_insert_with(|| {
                    images.push(image.clone());
                    images.len() - 1
                });
                texture.hash = Some(hash.clone());
                texture.size = Some(Resolution {
                    width: image.width,
                    height: image.height,
                });
                drawn.hash = Some(hash.clone());
            } else if texture.hash.is_none() {
                let name = if texture.name.is_empty() {
                    &texture.id
                } else {
                    &texture.name
                };
                let (severity, message) = if !used.contains(&index) {
                    (
                        "info",
                        format!("The texture {name} is missing, but no side uses it."),
                    )
                } else if library.is_some() {
                    (
                        "error",
                        format!(
                            "The asset library has no texture {name}. No pack can be built with it, so servers will not take a release with this entry."
                        ),
                    )
                } else {
                    (
                        "info",
                        format!(
                            "The texture {name} is not in this file. The preview draws a checkerboard instead. A pack needs it in the project or in the asset library."
                        ),
                    )
                };
                notes.push(Finding {
                    severity,
                    path: format!("/textures/{index}"),
                    message,
                });
                // The baker needs an address for every texture.
                let missing = blake3::hash(format!("missing texture {index}").as_bytes());
                drawn.hash = missing.to_hex().as_str().parse().ok();
            }
        }
        // The notes say more about a texture than the importer can.
        import.report.diagnostics.retain(|d| {
            d.code != DiagnosticCode::MissingTexture || !d.path.starts_with("/textures/")
        });
        let mut loaded = Self::finish(bytes, import, &drawn, images, hashes)?;
        loaded.notes = notes;
        Ok(loaded)
    }

    /// Import a Java model JSON with the textures found for its resources.
    /// `bound` replaces its texture variables, see [`import_java_model`].
    pub(crate) fn from_java(
        bytes: &[u8],
        bound: &BTreeMap<String, String>,
        textures: &BTreeMap<String, (AssetHash, Image)>,
    ) -> Result<Self, Rejected> {
        let mut images = Vec::new();
        let mut hashes = BTreeMap::new();
        let import = import_java_model(bytes, bound, |name| {
            let (hash, image) = textures.get(name)?;
            hashes.entry(hash.clone()).or_insert_with(|| {
                images.push(image.clone());
                images.len() - 1
            });
            let size = Resolution {
                width: image.width,
                height: image.height,
            };
            Some((hash.clone(), size))
        })
        .map_err(|error| java_rejected(&error, bytes))?;
        // The baker needs an address for every texture. One without an image
        // is drawn as a checkerboard.
        let mut drawn = import.model.clone();
        for texture in &mut drawn.textures {
            if texture.hash.is_none() {
                let name = blake3::hash(texture.name.as_bytes());
                texture.hash = name.to_hex().as_str().parse().ok();
            }
        }
        Self::finish(bytes, import, &drawn, images, hashes)
    }

    fn finish(
        bytes: &[u8],
        import: ImportedModel,
        drawn: &Model,
        images: Vec<Image>,
        hashes: BTreeMap<AssetHash, usize>,
    ) -> Result<Self, Rejected> {
        let baked = bake(drawn, BakeProfile::Java26_4_1).map_err(|error| {
            let path = match &error {
                atoll_model::BakeError::Invalid { path, .. }
                | atoll_model::BakeError::MissingTexture { path } => path.clone(),
            };
            Rejected {
                summary: error.to_string(),
                findings: vec![Finding {
                    severity: "error",
                    path,
                    message: match &error {
                        atoll_model::BakeError::Invalid { reason, .. } => capitalize(reason),
                        atoll_model::BakeError::MissingTexture { .. } => {
                            "Embed this texture in the project or remove the face.".into()
                        }
                    },
                }],
            }
        })?;
        let rig = Rig::from_baked(&baked, |_| "atoll:preview".parse().ok()).map_err(|error| {
            Rejected {
                summary: error.to_string(),
                findings: Vec::new(),
            }
        })?;
        Ok(Self {
            import,
            baked,
            rig,
            images,
            hashes,
            digest: blake3::hash(bytes).to_hex().to_string(),
            notes: Vec::new(),
            bytes: std::rc::Rc::new(bytes.to_vec()),
        })
    }

    pub(crate) fn model(&self) -> &Model {
        &self.import.model
    }

    /// Differs when the file or one of its textures differs. The same file can
    /// have other textures in another definition.
    pub(crate) fn look(&self) -> String {
        let textures: Vec<_> = self.hashes.keys().map(ToString::to_string).collect();
        let textures = blake3::hash(textures.join(" ").as_bytes()).to_hex();
        format!("{}/{textures}", self.digest)
    }

    /// Whether the source was a Java model JSON.
    pub(crate) fn is_java(&self) -> bool {
        self.model().meta.format_version == "java"
    }

    /// Non-fatal import and bake findings, in source order.
    pub(crate) fn findings(&self) -> Vec<Finding> {
        // The importer reports missing textures in the order of the table.
        let missing = self.model().textures.iter().filter(|t| t.hash.is_none());
        let mut missing = missing.map(|t| t.name.as_str());
        let java = self.is_java();
        let import = self.import.report.diagnostics.iter().map(move |d| {
            let texture = if java && d.code == DiagnosticCode::MissingTexture {
                missing.next()
            } else {
                None
            };
            let (severity, message) = match texture {
                None => ("warning", code_message(d.code).to_owned()),
                Some(name) if of_the_game(name) => (
                    "info",
                    format!("{name} is a texture of the game. The preview draws a checkerboard instead."),
                ),
                Some(name) => (
                    "error",
                    format!("The asset library has no texture {name}. No pack can be built with it, so servers will not take a release with this entry."),
                ),
            };
            Finding {
                severity,
                path: d.path.clone(),
                message,
            }
        });
        let bake = self.baked.diagnostics.iter().map(|d| Finding {
            severity: "info",
            path: d.path.clone(),
            message: d.code.to_string(),
        });
        self.notes
            .iter()
            .cloned()
            .chain(import)
            .chain(bake)
            .collect()
    }

    /// Triangles for one pose. `Motion::Clip` uses the server's sampler.
    pub(crate) fn triangles(&self, motion: Motion<'_>) -> Result<Vec<Triangle>, String> {
        let pose = self
            .rig
            .pose(Affine::IDENTITY, motion)
            .map_err(|e| e.to_string())?;
        let worlds: Vec<Affine> = pose.worlds().collect();
        let mut out = Vec::new();
        for (index, node) in self.baked.nodes.iter().enumerate() {
            let Some(display) = &node.display else {
                continue;
            };
            let world = worlds[index];
            for element in &display.elements {
                for (&direction, face) in &element.faces {
                    let image = face
                        .texture
                        .strip_prefix('#')
                        .and_then(|var| display.textures.get(var))
                        .and_then(|hash| self.hashes.get(hash).copied());
                    let corners = face_corners(element.from, element.to, direction).map(|p| {
                        let p = rotate(element.rotation.as_ref(), p);
                        // Item space is centered on 8 and measured in sixteenths.
                        let local = p.map(|c| (c - 8.) / 16. * display.compensation);
                        world.transform_point(local)
                    });
                    let uvs = face_uvs(face.uv, face.rotation);
                    out.push(Triangle {
                        positions: [corners[0], corners[1], corners[2]],
                        uvs: [uvs[0], uvs[1], uvs[2]],
                        image,
                        node: index,
                    });
                    out.push(Triangle {
                        positions: [corners[0], corners[2], corners[3]],
                        uvs: [uvs[0], uvs[2], uvs[3]],
                        image,
                        node: index,
                    });
                }
            }
        }
        Ok(out)
    }
}

/// Whether the client has this texture without a pack.
pub(crate) fn of_the_game(resource: &str) -> bool {
    resource.starts_with("minecraft:")
}

fn capitalize(reason: &str) -> String {
    let mut chars = reason.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect::<String>() + ".",
        None => String::new(),
    }
}

pub(crate) fn decode_png(bytes: &[u8]) -> Option<Image> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if u64::from(width) * u64::from(height) > 4096 * 4096 {
        return None;
    }
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let data = &buffer[..frame.buffer_size()];
    let rgba = match frame.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some(Image {
        width,
        height,
        rgba,
    })
}

fn rotate(rotation: Option<&ElementRotation>, p: [f64; 3]) -> [f64; 3] {
    let (origin, angles, rescale) = match rotation {
        None => return p,
        Some(ElementRotation::Xyz {
            origin,
            x,
            y,
            z,
            rescale,
        }) => (*origin, [*x, *y, *z], *rescale),
        Some(ElementRotation::Axis {
            origin,
            axis,
            angle,
            rescale,
        }) => {
            let mut angles = [0.; 3];
            angles[match axis {
                'x' => 0,
                'y' => 1,
                _ => 2,
            }] = *angle;
            (*origin, angles, *rescale)
        }
    };
    let r = Affine::trs([0.; 3], angles, [1.; 3]);
    // The client stretches a rescaled element along each of its own axes
    // until the turned axis reaches a side of the unit cube again.
    let stretch = |axis: usize| {
        let mut unit = [0.; 3];
        unit[axis] = 1.;
        let longest = r.transform_point(unit).map(f64::abs);
        longest.into_iter().fold(0., f64::max).recip()
    };
    let offset = r.transform_point(std::array::from_fn(|i| {
        (p[i] - origin[i]) * if rescale { stretch(i) } else { 1. }
    }));
    [
        offset[0] + origin[0],
        offset[1] + origin[1],
        offset[2] + origin[2],
    ]
}

/// Top-left, top-right, bottom-right and bottom-left as seen from outside.
pub(crate) fn face_corners(from: [f64; 3], to: [f64; 3], direction: Direction) -> [[f64; 3]; 4] {
    let [x1, y1, z1] = std::array::from_fn(|i| from[i].min(to[i]));
    let [x2, y2, z2] = std::array::from_fn(|i| from[i].max(to[i]));
    match direction {
        Direction::North => [[x2, y2, z1], [x1, y2, z1], [x1, y1, z1], [x2, y1, z1]],
        Direction::South => [[x1, y2, z2], [x2, y2, z2], [x2, y1, z2], [x1, y1, z2]],
        Direction::East => [[x2, y2, z2], [x2, y2, z1], [x2, y1, z1], [x2, y1, z2]],
        Direction::West => [[x1, y2, z1], [x1, y2, z2], [x1, y1, z2], [x1, y1, z1]],
        Direction::Up => [[x1, y2, z1], [x2, y2, z1], [x2, y2, z2], [x1, y2, z2]],
        Direction::Down => [[x1, y1, z2], [x2, y1, z2], [x2, y1, z1], [x1, y1, z1]],
    }
}

/// Corner UVs in the same order, after a clockwise texture rotation.
fn face_uvs(uv: [f64; 4], rotation: u16) -> [[f64; 2]; 4] {
    let [u1, v1, u2, v2] = uv.map(|c| c / 16.);
    let base = [[u1, v1], [u2, v1], [u2, v2], [u1, v2]];
    let steps = usize::from(rotation / 90 % 4);
    std::array::from_fn(|i| base[(i + 4 - steps) % 4])
}

/// Playback settings for the timeline, resolved to one clip-local time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Playhead {
    pub time: f64,
    pub looping: bool,
}

impl Playhead {
    /// Clip-local time after looping or clamping.
    pub(crate) fn local(self, length: f64) -> f64 {
        if length <= 0. {
            0.
        } else if self.looping {
            self.time.rem_euclid(length)
        } else {
            self.time.clamp(0., length)
        }
    }
}

impl Loaded {
    /// Source bone UUID of a manifest node, absent for split children and the loose root.
    pub(crate) fn bone_uuid(&self, index: usize) -> Option<&str> {
        self.baked.nodes.get(index)?.id.strip_prefix("bone:")
    }

    /// Blend two server samples per node by weight. Weight zero is clip A alone.
    pub(crate) fn blended(
        &self,
        a: &Sampler<'_>,
        b: &Sampler<'_>,
        times: (f64, f64),
        weight: f64,
    ) -> Result<Vec<LocalPose>, String> {
        let sample = |sampler: &Sampler<'_>, uuid: Option<&str>, time: f64| match uuid {
            Some(uuid) if sampler.clip().animators.contains_key(uuid) => {
                sampler.sample(uuid, time).map_err(|e| e.to_string())
            }
            _ => Ok(LocalPose::default()),
        };
        (0..self.rig.node_count())
            .map(|index| {
                let uuid = self.bone_uuid(index);
                let (pa, pb) = (sample(a, uuid, times.0)?, sample(b, uuid, times.1)?);
                let lerp = |x: [f64; 3], y: [f64; 3]| -> [f64; 3] {
                    std::array::from_fn(|i| x[i] + (y[i] - x[i]) * weight)
                };
                Ok(LocalPose {
                    position: lerp(pa.position, pb.position),
                    rotation: lerp(pa.rotation, pb.rotation),
                    scale: lerp(pa.scale, pb.scale),
                })
            })
            .collect()
    }
}
