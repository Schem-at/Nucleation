

export { RegionBounds } from "./RegionBounds.mjs"

export { ItemScale } from "./ItemScale.mjs"

export { MeshBounds } from "./MeshBounds.mjs"

export { MeshProgress } from "./MeshProgress.mjs"

export { TextureInfo } from "./TextureInfo.mjs"

export { BlockPos } from "./BlockPos.mjs"

export { Dimensions } from "./Dimensions.mjs"

export { FieldBounds } from "./FieldBounds.mjs"

export { FieldNormal } from "./FieldNormal.mjs"

export { FieldRange } from "./FieldRange.mjs"

export { FieldSample } from "./FieldSample.mjs"

export { AnimationEffect } from "./AnimationEffect.mjs"

export { BuildAnimation } from "./BuildAnimation.mjs"

export { VideoConfig } from "./VideoConfig.mjs"

export { Autostack } from "./Autostack.mjs"

export { Blocks } from "./Blocks.mjs"

export { Brush } from "./Brush.mjs"

export { BuildingTool } from "./BuildingTool.mjs"

export { Curve3D } from "./Curve3D.mjs"

export { Palette } from "./Palette.mjs"

export { PaletteBuilder } from "./PaletteBuilder.mjs"

export { Shape } from "./Shape.mjs"

export { DefinitionRegion } from "./DefinitionRegion.mjs"

export { SchematicRegions } from "./SchematicRegions.mjs"

export { Design } from "./Design.mjs"

export { Diff } from "./Diff.mjs"

export { Fingerprint } from "./Fingerprint.mjs"

export { DistanceField } from "./DistanceField.mjs"

export { Geo } from "./Geo.mjs"

export { Grid2D } from "./Grid2D.mjs"

export { Hdl } from "./Hdl.mjs"

export { TickSimulation } from "./TickSimulation.mjs"

export { ChunkMeshResult } from "./ChunkMeshResult.mjs"

export { ItemModelConfig } from "./ItemModelConfig.mjs"

export { ItemModelPackBuilder } from "./ItemModelPackBuilder.mjs"

export { ItemModelResult } from "./ItemModelResult.mjs"

export { MeshBytes } from "./MeshBytes.mjs"

export { MeshConfig } from "./MeshConfig.mjs"

export { MeshJob } from "./MeshJob.mjs"

export { MeshResult } from "./MeshResult.mjs"

export { MultiMeshResult } from "./MultiMeshResult.mjs"

export { RawMeshExport } from "./RawMeshExport.mjs"

export { ResourcePack } from "./ResourcePack.mjs"

export { ResourcePackList } from "./ResourcePackList.mjs"

export { TextureAtlas } from "./TextureAtlas.mjs"

export { Nbt } from "./Nbt.mjs"

export { RenderConfig } from "./RenderConfig.mjs"

export { Renderer } from "./Renderer.mjs"

export { Routing } from "./Routing.mjs"

export { BlockState } from "./BlockState.mjs"

export { Schematic } from "./Schematic.mjs"

export { SchematicBytes } from "./SchematicBytes.mjs"

export { SchematicSplitResult } from "./SchematicSplitResult.mjs"

export { SchematicBuilder } from "./SchematicBuilder.mjs"

export { Scripting } from "./Scripting.mjs"

export { Field } from "./Field.mjs"

export { FieldExprBuilder } from "./FieldExprBuilder.mjs"

export { Material } from "./Material.mjs"

export { MaterialBuilder } from "./MaterialBuilder.mjs"

export { MaterialCondition } from "./MaterialCondition.mjs"

export { ScatterRule } from "./ScatterRule.mjs"

export { VoxelPipeline } from "./VoxelPipeline.mjs"

export { CellExecutor } from "./CellExecutor.mjs"

export { CircuitBuilder } from "./CircuitBuilder.mjs"

export { ExecutionMode } from "./ExecutionMode.mjs"

export { IoLayout } from "./IoLayout.mjs"

export { IoLayoutBuilder } from "./IoLayoutBuilder.mjs"

export { IoType } from "./IoType.mjs"

export { LayoutFunction } from "./LayoutFunction.mjs"

export { MchprsWorld } from "./MchprsWorld.mjs"

export { OutputCondition } from "./OutputCondition.mjs"

export { RedstoneGraph } from "./RedstoneGraph.mjs"

export { SortStrategy } from "./SortStrategy.mjs"

export { TypedCircuitExecutor } from "./TypedCircuitExecutor.mjs"

export { Value } from "./Value.mjs"

export { Store } from "./Store.mjs"

export { StoreIo } from "./StoreIo.mjs"

export { VoxelModel } from "./VoxelModel.mjs"

export { Voxelizer } from "./Voxelizer.mjs"

export { CellularSdfConfig } from "./CellularSdfConfig.mjs"

export { GeneratedChunk } from "./GeneratedChunk.mjs"

export { GeneratedWorldStream } from "./GeneratedWorldStream.mjs"

export { WorldGenerator } from "./WorldGenerator.mjs"

export { WsPartitionHints } from "./WsPartitionHints.mjs"

export { WsProfile } from "./WsProfile.mjs"

export { WsRunResult } from "./WsRunResult.mjs"

export { WsSegmentJob } from "./WsSegmentJob.mjs"

export { WorldChunkView } from "./WorldChunkView.mjs"

export { WorldSink } from "./WorldSink.mjs"

export { WorldStream } from "./WorldStream.mjs"

export { ImageDither } from "./ImageDither.mjs"

export { ImageOrientation } from "./ImageOrientation.mjs"

export { InterpolationSpace } from "./InterpolationSpace.mjs"

export { GridColormap } from "./GridColormap.mjs"

export { TickSettleMode } from "./TickSettleMode.mjs"

export { MeshPhase } from "./MeshPhase.mjs"

export { FieldAxis } from "./FieldAxis.mjs"

export { FieldCellMode } from "./FieldCellMode.mjs"

export { FieldChannel } from "./FieldChannel.mjs"

export { FieldDistanceKind } from "./FieldDistanceKind.mjs"

export { FieldNoiseBasis } from "./FieldNoiseBasis.mjs"

export { ScatterFace } from "./ScatterFace.mjs"

export { NucleationError } from "./NucleationError.mjs"

export { GeneratedChunkCoverage } from "./GeneratedChunkCoverage.mjs"

export { GeneratedChunkOverlayMode } from "./GeneratedChunkOverlayMode.mjs"

import wasm from "./diplomat-wasm.mjs";
import {FUNCTION_PARAM_ALLOC, internalConstructor} from "./diplomat-runtime.mjs";

FUNCTION_PARAM_ALLOC.reserve(internalConstructor, wasm, 64);
