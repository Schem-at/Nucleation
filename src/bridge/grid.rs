//! Diplomat bridge for vectorized 2D heightmap / scalar grids ([`crate::grid::Grid2D`]).

#[diplomat::bridge]
pub mod ffi {
    use super::super::schematic::ffi::Schematic;
    use super::super::sdf::ffi::Field;
    use super::super::shared::ffi::NucleationError;

    /// Built-in colormaps for converting a [`Grid2D`] to RGBA8 pixels.
    pub enum GridColormap {
        Grayscale,
        Terrain,
        Viridis,
        Heatmap,
    }

    impl GridColormap {
        fn to_core(self) -> crate::grid::GridColormap {
            match self {
                GridColormap::Grayscale => crate::grid::GridColormap::Grayscale,
                GridColormap::Terrain => crate::grid::GridColormap::Terrain,
                GridColormap::Viridis => crate::grid::GridColormap::Viridis,
                GridColormap::Heatmap => crate::grid::GridColormap::Heatmap,
            }
        }
    }

    /// Vectorized Rust-backed 2D scalar heightmap/field buffer (`width × height`).
    #[diplomat::opaque_mut]
    pub struct Grid2D(pub(crate) crate::grid::Grid2D);

    impl Grid2D {
        /// Create a `width × height` grid initialized to `fill`.
        pub fn create(width: u32, height: u32, fill: f32) -> Result<Box<Grid2D>, NucleationError> {
            crate::grid::Grid2D::new(width as usize, height as usize, fill)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|detail| {
                    crate::bridge::set_last_error_detail(detail);
                    NucleationError::InvalidArgument
                })
        }

        /// Create a `width × height` grid from flat row-major (`z * width + x`) `f32` values.
        pub fn from_slice(
            width: u32,
            height: u32,
            values: &[f32],
        ) -> Result<Box<Grid2D>, NucleationError> {
            crate::grid::Grid2D::from_slice(width as usize, height as usize, values)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|detail| {
                    crate::bridge::set_last_error_detail(detail);
                    NucleationError::InvalidArgument
                })
        }

        /// Sample any Nucleation [`Field`] on a 2D `width × height` grid at elevation `y`.
        #[allow(clippy::too_many_arguments)]
        pub fn from_field(
            field: &Field,
            min_x: f32,
            min_z: f32,
            width: u32,
            height: u32,
            y: f32,
            step: f32,
        ) -> Result<Box<Grid2D>, NucleationError> {
            crate::grid::Grid2D::from_field(
                &field.0,
                min_x,
                min_z,
                width as usize,
                height as usize,
                y,
                step,
            )
            .map(|g| Box::new(Grid2D(g)))
            .map_err(|detail| {
                crate::bridge::set_last_error_detail(detail);
                NucleationError::InvalidArgument
            })
        }

        pub fn width(&self) -> u32 {
            self.0.width() as u32
        }

        pub fn height(&self) -> u32 {
            self.0.height() as u32
        }

        pub fn len(&self) -> usize {
            self.0.len()
        }

        pub fn get(&self, x: u32, z: u32) -> f32 {
            self.0.get(x as usize, z as usize)
        }

        pub fn set(&mut self, x: u32, z: u32, value: f32) -> bool {
            self.0.set(x as usize, z as usize, value)
        }

        pub fn min_val(&self) -> f32 {
            self.0.min_max().0
        }

        pub fn max_val(&self) -> f32 {
            self.0.min_max().1
        }

        /// Copy the flat row-major `f32` samples into `out`, returning the number of floats written.
        pub fn copy_data_into(&self, out: &mut [f32]) -> usize {
            let src = self.0.as_slice();
            let n = src.len().min(out.len());
            out[..n].copy_from_slice(&src[..n]);
            n
        }

        /// Render the normalized grid as RGBA8 pixels into `out` (`width * height * 4` bytes).
        /// Returns the number of bytes written.
        pub fn copy_rgba_into(&self, colormap: GridColormap, out: &mut [u8]) -> usize {
            let rgba = self.0.to_rgba_bytes(colormap.to_core());
            let n = rgba.len().min(out.len());
            out[..n].copy_from_slice(&rgba[..n]);
            n
        }

        pub fn normalize(&self) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.normalize()))
        }

        pub fn clamp(&self, lo: f32, hi: f32) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.clamp(lo, hi)))
        }

        pub fn scale_offset(&self, mul: f32, add: f32) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.scale_offset(mul, add)))
        }

        pub fn terrace(&self, steps: u32) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.terrace(steps)))
        }

        pub fn add_grid(&self, other: &Grid2D) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .add_grid(&other.0)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn sub_grid(&self, other: &Grid2D) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .sub_grid(&other.0)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn mul_grid(&self, other: &Grid2D) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .mul_grid(&other.0)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn min_grid(&self, other: &Grid2D) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .min_grid(&other.0)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn max_grid(&self, other: &Grid2D) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .max_grid(&other.0)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn lerp_grid(&self, other: &Grid2D, t: f32) -> Result<Box<Grid2D>, NucleationError> {
            self.0
                .lerp_grid(&other.0, t)
                .map(|g| Box::new(Grid2D(g)))
                .map_err(|_| NucleationError::InvalidArgument)
        }

        pub fn blur(&self, radius: u32) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.blur(radius)))
        }

        /// Fast 4-neighbour thermal erosion over the heightmap.
        pub fn erode(&self, iterations: u32, talus: f32, rate: f32) -> Box<Grid2D> {
            Box::new(Grid2D(self.0.erode(iterations, talus, rate)))
        }

        /// Materialize a layered terrain [`Schematic`] directly from this heightmap.
        #[allow(clippy::too_many_arguments)]
        pub fn to_schematic_heightmap(
            &self,
            amplitude: f32,
            base_y: i32,
            water_y: i32,
            surface_block: &DiplomatStr,
            subsurface_block: &DiplomatStr,
            deep_block: &DiplomatStr,
            water_block: &DiplomatStr,
        ) -> Result<Box<Schematic>, NucleationError> {
            let surface =
                std::str::from_utf8(surface_block).map_err(|_| NucleationError::InvalidArgument)?;
            let subsurface = std::str::from_utf8(subsurface_block)
                .map_err(|_| NucleationError::InvalidArgument)?;
            let deep =
                std::str::from_utf8(deep_block).map_err(|_| NucleationError::InvalidArgument)?;
            let water =
                std::str::from_utf8(water_block).map_err(|_| NucleationError::InvalidArgument)?;
            self.0
                .to_schematic_heightmap(amplitude, base_y, water_y, surface, subsurface, deep, water)
                .map(|s| Box::new(Schematic(s)))
                .map_err(|detail| {
                    crate::bridge::set_last_error_detail(detail);
                    NucleationError::InvalidArgument
                })
        }

        /// Materialize a multi-biome terrain [`Schematic`] using elevation (`self`),
        /// `moisture`, and a JSON array of biome rules:
        /// `[{"max_elev":0.35,"surface":"minecraft:sand","subsurface":"minecraft:sandstone"}, ...]`.
        #[allow(clippy::too_many_arguments)]
        pub fn to_schematic_biomes(
            &self,
            moisture: &Grid2D,
            amplitude: f32,
            base_y: i32,
            water_y: i32,
            water_block: &DiplomatStr,
            biomes_json: &DiplomatStr,
        ) -> Result<Box<Schematic>, NucleationError> {
            let water =
                std::str::from_utf8(water_block).map_err(|_| NucleationError::InvalidArgument)?;
            let json =
                std::str::from_utf8(biomes_json).map_err(|_| NucleationError::InvalidArgument)?;
            let rules: Vec<crate::grid::BiomeRule> =
                serde_json::from_str(json).map_err(|_| NucleationError::Parse)?;
            self.0
                .to_schematic_biomes(&moisture.0, amplitude, base_y, water_y, water, &rules)
                .map(|s| Box::new(Schematic(s)))
                .map_err(|detail| {
                    crate::bridge::set_last_error_detail(detail);
                    NucleationError::InvalidArgument
                })
        }
    }
}
