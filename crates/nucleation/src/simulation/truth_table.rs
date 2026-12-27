use super::MchprsWorld;
use crate::UniversalSchematic;
use mchprs_blocks::BlockPos;
use mchprs_world::World;
use std::collections::HashMap;

/// Generates a truth table for a redstone circuit
///
/// Automatically finds all levers (inputs) and redstone lamps (outputs)
/// and tests all possible input combinations.
///
/// # Example
///
/// ```
/// use nucleation::simulation::generate_truth_table;
///
/// // `schematic` is a lever wired to a lamp.
/// # use nucleation::UniversalSchematic;
/// # let mut schematic = UniversalSchematic::new("lever and lamp".into());
/// # for x in 0..4 {
/// #     schematic.set_block_str(x, 0, 0, "minecraft:stone");
/// # }
/// # schematic.set_block_str(0, 1, 0, "minecraft:lever[facing=east,powered=false,face=floor]");
/// # for x in 1..3 {
/// #     schematic.set_block_str(x, 1, 0, "minecraft:redstone_wire[power=0,east=side,west=side,north=none,south=none]");
/// # }
/// # schematic.set_block_str(3, 1, 0, "minecraft:redstone_lamp[lit=false]");
/// let truth_table = generate_truth_table(&schematic);
///
/// assert_eq!(truth_table.len(), 2);
/// for row in truth_table {
///     assert_eq!(row["Input 0"], row["Output 0"]);
/// }
/// ```
pub fn generate_truth_table(schematic: &UniversalSchematic) -> Vec<HashMap<String, bool>> {
    let mut world = match MchprsWorld::new(schematic.clone()) {
        Ok(w) => w,
        Err(e) => {
            log::error!("Failed to create world: {}", e);
            return Vec::new();
        }
    };

    // Find all levers and lamps
    let (inputs, outputs) = find_inputs_and_outputs(&world);

    log::debug!("Inputs: {:?}", inputs);
    log::debug!("Outputs: {:?}", outputs);

    let mut truth_table = Vec::new();
    let input_combinations = generate_input_combinations(inputs.len());

    for combination in input_combinations {
        // Set lever states for this combination
        for (i, &input_pos) in inputs.iter().enumerate() {
            if combination[i] {
                world.on_use_block(input_pos);
            }
        }

        // Run simulation
        world.tick(20);
        world.flush();

        // Record results
        let mut result = HashMap::new();
        for (i, &input_pos) in inputs.iter().enumerate() {
            result.insert(format!("Input {}", i), world.get_lever_power(input_pos));
        }
        for (i, &output_pos) in outputs.iter().enumerate() {
            result.insert(format!("Output {}", i), world.is_lit(output_pos));
        }

        truth_table.push(result);

        // Reset world for next combination
        world = match MchprsWorld::new(schematic.clone()) {
            Ok(w) => w,
            Err(_) => return truth_table, // Return what we have so far
        };
    }

    truth_table
}

/// Finds all levers (inputs) and redstone lamps (outputs) in the circuit
fn find_inputs_and_outputs(world: &MchprsWorld) -> (Vec<BlockPos>, Vec<BlockPos>) {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();

    let dimensions = world.schematic.get_dimensions();
    for x in 0..dimensions.0 {
        for y in 0..dimensions.1 {
            for z in 0..dimensions.2 {
                let pos = BlockPos::new(x, y, z);
                let block = world.get_block(pos);
                let block_name = block.get_name();
                match block_name {
                    "lever" => inputs.push(pos),
                    "redstone_lamp" => outputs.push(pos),
                    _ => {}
                }
            }
        }
    }

    (inputs, outputs)
}

/// Generates all possible boolean combinations for n inputs
fn generate_input_combinations(num_inputs: usize) -> Vec<Vec<bool>> {
    (0..2usize.pow(num_inputs as u32))
        .map(|i| (0..num_inputs).map(|j| (i & (1 << j)) != 0).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_input_combinations() {
        let combos = generate_input_combinations(2);
        assert_eq!(combos.len(), 4);
        assert_eq!(combos[0], vec![false, false]);
        assert_eq!(combos[1], vec![true, false]);
        assert_eq!(combos[2], vec![false, true]);
        assert_eq!(combos[3], vec![true, true]);
    }
}
