// SPDX-License-Identifier: GPL-3.0-only
//! Zero-alloc-on-process Audio Routing DAG with Plugin Delay Compensation (PDC).
//!
//! Features:
//! - Deterministic topological execution order with cycle detection/rejection.
//! - Automatic Plugin Delay Compensation (PDC): computes longest-path latency
//!   per node and inserts exact `bus_delay_samples` ring-buffer delay lines on
//!   faster parallel branches so drums, vocals, and auxiliary sends arrive
//!   phase-coherent at every summing bus.
//! - Zero heap allocations inside [`AudioGraph::process_block`]: all scratch
//!   buffers and delay ring buffers are pre-allocated during [`AudioGraph::compile`].
//! - Lock-free bus summing with smooth `no_std` cubic/Padé soft-clip protection.

use alloc::vec;
use alloc::vec::Vec;

/// Stereo sample pair in floating-point linear amplitude (`[-1.0, 1.0]` nominal).
pub type StereoSample = [f32; 2];

/// Identifier of a node inside an [`AudioGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub usize);

/// Errors returned when building, compiling, or processing an [`AudioGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphError {
    /// A cycle was detected during topological sort.
    CycleDetected,
    /// A node identifier is out of bounds.
    InvalidNode,
    /// The graph has not been compiled since its last topology or latency change.
    NotCompiled,
    /// `block_len` exceeds the `max_block_size` configured at compile time.
    BlockTooLarge,
    /// `max_block_size` was zero.
    ZeroBlockSize,
}

/// A single processing node (track, aux bus, effect insert, or master bus).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioNode {
    pub id: NodeId,
    /// Reported processing latency of this node in stereo frames (samples).
    pub latency_samples: usize,
    /// Linear output gain applied after the node's processor runs.
    pub gain: f32,
    /// If true, the node outputs silence (though its latency path is preserved).
    pub mute: bool,
    /// If true, the node's processor is skipped and its effective latency is 0.
    pub bypass: bool,
}

impl AudioNode {
    /// Create a unity-gain, unmuted, active node with the given latency.
    pub const fn new(id: NodeId, latency_samples: usize) -> Self {
        Self {
            id,
            latency_samples,
            gain: 1.0,
            mute: false,
            bypass: false,
        }
    }

    /// Effective latency contributed by this node (0 when bypassed).
    #[inline]
    pub const fn effective_latency(&self) -> usize {
        if self.bypass {
            0
        } else {
            self.latency_samples
        }
    }
}

/// A directed audio routing connection from `from` to `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioEdge {
    pub from: NodeId,
    pub to: NodeId,
    /// Linear send gain applied when summing `from` into `to`.
    pub send_gain: f32,
    /// Automatically computed PDC delay inserted on this branch (in samples).
    pub bus_delay_samples: usize,
}

/// Pre-allocated fixed-capacity stereo delay ring buffer.
///
/// Never allocates during [`DelayLine::process_sample`].
#[derive(Clone, Debug)]
struct DelayLine {
    buf: Vec<StereoSample>,
    write_pos: usize,
}

impl DelayLine {
    fn new(delay_samples: usize) -> Self {
        Self {
            buf: vec![[0.0, 0.0]; delay_samples],
            write_pos: 0,
        }
    }

    #[inline]
    fn delay_samples(&self) -> usize {
        self.buf.len()
    }

    fn reset(&mut self) {
        for s in &mut self.buf {
            *s = [0.0, 0.0];
        }
        self.write_pos = 0;
    }

    /// Push one stereo sample in and return the delayed stereo sample out.
    #[inline]
    fn process_sample(&mut self, input: StereoSample) -> StereoSample {
        let len = self.buf.len();
        if len == 0 {
            return input;
        }
        let out = self.buf[self.write_pos];
        self.buf[self.write_pos] = input;
        self.write_pos += 1;
        if self.write_pos == len {
            self.write_pos = 0;
        }
        out
    }
}

/// Smooth `no_std` soft-clipping transfer function (Padé `tanh` approximation).
///
/// - Linear unity slope at `0.0` (`f(0) = 0`, `f'(0) = 1`).
/// - Strictly monotonic and odd (`f(-x) = -f(x)`).
/// - Smoothly saturates to `[-1.0, 1.0]` with `C1` continuity at `|x| = 3.0`.
/// - Handles `NaN` safely by returning `0.0`.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if x.is_nan() {
        return 0.0;
    }
    if x >= 3.0 {
        return 1.0;
    }
    if x <= -3.0 {
        return -1.0;
    }
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// Apply [`soft_clip`] to both channels of a stereo sample.
#[inline]
pub fn soft_clip_stereo(sample: StereoSample) -> StereoSample {
    [soft_clip(sample[0]), soft_clip(sample[1])]
}

/// Convert a floating-point stereo sample to a 16-bit PCM [`moan_core::Frame`]
/// with soft-clip protection.
#[inline]
pub fn stereo_to_pcm_frame(sample: StereoSample) -> moan_core::Frame {
    let clipped = soft_clip_stereo(sample);
    let l = (clipped[0] * 32767.0) as i32;
    let r = (clipped[1] * 32767.0) as i32;
    [
        l.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        r.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
    ]
}

/// Summary of the compiled routing plan and PDC latencies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledPlan {
    /// Nodes in deterministic topological execution order.
    pub order: Vec<NodeId>,
    /// Cumulative arrival latency (in samples) at each node's input.
    pub input_latency: Vec<usize>,
    /// Cumulative output latency (in samples) after each node's processing.
    pub output_latency: Vec<usize>,
    /// Maximum output latency across all nodes in the graph.
    pub total_graph_latency: usize,
}

/// Zero-alloc-on-process audio routing DAG with automatic Plugin Delay Compensation.
#[derive(Clone, Debug)]
pub struct AudioGraph {
    nodes: Vec<AudioNode>,
    edges: Vec<AudioEdge>,
    /// Master output node (if set); soft-clip protection is applied here when enabled.
    master: Option<NodeId>,
    /// Whether soft-clip protection is enabled on the master bus.
    soft_clip_master: bool,
    /// Compiled execution state (all pre-allocated during `compile`).
    compiled: Option<CompiledState>,
}

#[derive(Clone, Debug)]
struct CompiledState {
    max_block_size: usize,
    plan: CompiledPlan,
    /// Per-node pre-allocated stereo scratch buffers (`nodes.len()` x `max_block_size`).
    node_buffers: Vec<Vec<StereoSample>>,
    /// Outgoing edge indices grouped per node (`outgoing[node_idx]`).
    outgoing: Vec<Vec<usize>>,
    /// One pre-allocated delay line per edge (aligned with `edges`).
    delay_lines: Vec<DelayLine>,
}

impl Default for AudioGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioGraph {
    /// Create an empty audio routing graph with master soft-clipping enabled.
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            master: None,
            soft_clip_master: true,
            compiled: None,
        }
    }

    /// Add a node with the specified plugin latency (in samples) and return its [`NodeId`].
    pub fn add_node(&mut self, latency_samples: usize) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(AudioNode::new(id, latency_samples));
        self.compiled = None;
        id
    }

    /// Designate which node acts as the master output bus.
    pub fn set_master(&mut self, id: NodeId) -> Result<(), GraphError> {
        if id.0 >= self.nodes.len() {
            return Err(GraphError::InvalidNode);
        }
        self.master = Some(id);
        Ok(())
    }

    /// Return the configured master node, if any.
    pub fn master(&self) -> Option<NodeId> {
        self.master
    }

    /// Enable or disable soft-clip protection on the master bus.
    pub fn set_soft_clip_master(&mut self, enabled: bool) {
        self.soft_clip_master = enabled;
    }

    /// Update a node's reported plugin latency. Invalidates the compiled plan.
    pub fn set_node_latency(&mut self, id: NodeId, latency_samples: usize) -> Result<(), GraphError> {
        let node = self.nodes.get_mut(id.0).ok_or(GraphError::InvalidNode)?;
        if node.latency_samples != latency_samples {
            node.latency_samples = latency_samples;
            self.compiled = None;
        }
        Ok(())
    }

    /// Update a node's gain (safe without recompiling).
    pub fn set_node_gain(&mut self, id: NodeId, gain: f32) -> Result<(), GraphError> {
        let node = self.nodes.get_mut(id.0).ok_or(GraphError::InvalidNode)?;
        node.gain = gain;
        Ok(())
    }

    /// Mute or unmute a node (safe without recompiling).
    pub fn set_node_mute(&mut self, id: NodeId, mute: bool) -> Result<(), GraphError> {
        let node = self.nodes.get_mut(id.0).ok_or(GraphError::InvalidNode)?;
        node.mute = mute;
        Ok(())
    }

    /// Bypass or unbypass a node. Invalidates the compiled plan because effective latency changes.
    pub fn set_node_bypass(&mut self, id: NodeId, bypass: bool) -> Result<(), GraphError> {
        let node = self.nodes.get_mut(id.0).ok_or(GraphError::InvalidNode)?;
        if node.bypass != bypass {
            node.bypass = bypass;
            self.compiled = None;
        }
        Ok(())
    }

    /// Connect `from` -> `to` with the given linear send gain.
    pub fn connect(
        &mut self,
        from: NodeId,
        to: NodeId,
        send_gain: f32,
    ) -> Result<usize, GraphError> {
        if from.0 >= self.nodes.len() || to.0 >= self.nodes.len() {
            return Err(GraphError::InvalidNode);
        }
        let edge_idx = self.edges.len();
        self.edges.push(AudioEdge {
            from,
            to,
            send_gain,
            bus_delay_samples: 0,
        });
        self.compiled = None;
        Ok(edge_idx)
    }

    /// Borrow all nodes in the graph.
    pub fn nodes(&self) -> &[AudioNode] {
        &self.nodes
    }

    /// Borrow all edges in the graph (with computed `bus_delay_samples` after [`Self::compile`]).
    pub fn edges(&self) -> &[AudioEdge] {
        &self.edges
    }

    /// Return the computed PDC delay (in samples) for the first edge matching `(from, to)`.
    pub fn edge_delay_samples(&self, from: NodeId, to: NodeId) -> Option<usize> {
        self.edges
            .iter()
            .find(|e| e.from == from && e.to == to)
            .map(|e| e.bus_delay_samples)
    }

    /// Return the compiled plan if the graph is currently compiled.
    pub fn compiled_plan(&self) -> Option<&CompiledPlan> {
        self.compiled.as_ref().map(|c| &c.plan)
    }

    /// Compile the routing DAG:
    /// 1. Validates acyclicity via Kahn's topological sort (rejects cycles with [`GraphError::CycleDetected`]).
    /// 2. Computes longest-path cumulative latencies and assigns exact `bus_delay_samples` to every edge.
    /// 3. Pre-allocates all node scratch buffers and edge delay ring buffers for `max_block_size`.
    pub fn compile(&mut self, max_block_size: usize) -> Result<&CompiledPlan, GraphError> {
        if max_block_size == 0 {
            return Err(GraphError::ZeroBlockSize);
        }

        let n = self.nodes.len();
        let mut in_degree = vec![0usize; n];
        let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); n];

        for (edge_idx, edge) in self.edges.iter().enumerate() {
            if edge.from.0 >= n || edge.to.0 >= n {
                return Err(GraphError::InvalidNode);
            }
            if edge.from == edge.to {
                return Err(GraphError::CycleDetected);
            }
            in_degree[edge.to.0] += 1;
            outgoing[edge.from.0].push(edge_idx);
        }

        // Deterministic Kahn's topological sort (lowest NodeId first among ready nodes).
        let mut ready: Vec<usize> = Vec::with_capacity(n);
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                ready.push(idx);
            }
        }

        let mut order: Vec<NodeId> = Vec::with_capacity(n);
        while !ready.is_empty() {
            // Pick smallest ready node id for determinism.
            let mut min_pos = 0;
            for i in 1..ready.len() {
                if ready[i] < ready[min_pos] {
                    min_pos = i;
                }
            }
            let u = ready.swap_remove(min_pos);
            order.push(NodeId(u));

            for &edge_idx in &outgoing[u] {
                let v = self.edges[edge_idx].to.0;
                in_degree[v] -= 1;
                if in_degree[v] == 0 {
                    ready.push(v);
                }
            }
        }

        if order.len() != n {
            self.compiled = None;
            return Err(GraphError::CycleDetected);
        }

        // Compute longest-path arrival and departure latencies in topological order.
        let mut input_latency = vec![0usize; n];
        let mut output_latency = vec![0usize; n];

        for &node_id in &order {
            let u = node_id.0;
            let out_lat = input_latency[u].saturating_add(self.nodes[u].effective_latency());
            output_latency[u] = out_lat;
            for &edge_idx in &outgoing[u] {
                let v = self.edges[edge_idx].to.0;
                if out_lat > input_latency[v] {
                    input_latency[v] = out_lat;
                }
            }
        }

        let total_graph_latency = output_latency.iter().copied().max().unwrap_or(0);

        // Assign bus_delay_samples on every edge so all branches arrive phase-coherent at `edge.to`.
        let mut delay_lines = Vec::with_capacity(self.edges.len());
        for edge in &mut self.edges {
            let needed = input_latency[edge.to.0].saturating_sub(output_latency[edge.from.0]);
            edge.bus_delay_samples = needed;
            delay_lines.push(DelayLine::new(needed));
        }

        // Pre-allocate scratch buffers for every node so `process_block` never allocates.
        let node_buffers = vec![vec![[0.0, 0.0]; max_block_size]; n];

        let plan = CompiledPlan {
            order,
            input_latency,
            output_latency,
            total_graph_latency,
        };

        self.compiled = Some(CompiledState {
            max_block_size,
            plan,
            node_buffers,
            outgoing,
            delay_lines,
        });

        Ok(&self.compiled.as_ref().unwrap().plan)
    }

    /// Clear all delay line state and scratch buffers without reallocating.
    pub fn reset_state(&mut self) {
        if let Some(state) = &mut self.compiled {
            for dl in &mut state.delay_lines {
                dl.reset();
            }
            for buf in &mut state.node_buffers {
                for s in buf.iter_mut() {
                    *s = [0.0, 0.0];
                }
            }
        }
    }

    /// Read the output buffer of `node` from the most recent [`Self::process_block`] call.
    pub fn node_output(&self, node: NodeId, block_len: usize) -> Result<&[StereoSample], GraphError> {
        let state = self.compiled.as_ref().ok_or(GraphError::NotCompiled)?;
        if block_len > state.max_block_size {
            return Err(GraphError::BlockTooLarge);
        }
        let buf = state
            .node_buffers
            .get(node.0)
            .ok_or(GraphError::InvalidNode)?;
        Ok(&buf[..block_len])
    }

    /// Process one audio block of `block_len` stereo frames with **zero heap allocations**.
    ///
    /// - `inputs`: external audio feeds injected into the specified nodes before execution.
    /// - `processor`: per-node DSP callback invoked in topological order for active, unmuted,
    ///   non-bypassed nodes on their stereo buffer `&mut [StereoSample]`.
    /// - Returns the master node's output slice (if a master was set) or an empty slice.
    pub fn process_block<F>(
        &mut self,
        inputs: &[(NodeId, &[StereoSample])],
        block_len: usize,
        mut processor: F,
    ) -> Result<&[StereoSample], GraphError>
    where
        F: FnMut(NodeId, &mut [StereoSample]),
    {
        let state = self.compiled.as_mut().ok_or(GraphError::NotCompiled)?;
        if block_len > state.max_block_size {
            return Err(GraphError::BlockTooLarge);
        }

        // 1. Zero all pre-allocated node scratch buffers for this block.
        for buf in &mut state.node_buffers {
            for s in &mut buf[..block_len] {
                *s = [0.0, 0.0];
            }
        }

        // 2. Inject external inputs (lock-free additive summing into node buffers).
        for &(node_id, feed) in inputs {
            let buf = state
                .node_buffers
                .get_mut(node_id.0)
                .ok_or(GraphError::InvalidNode)?;
            let count = block_len.min(feed.len());
            for i in 0..count {
                buf[i][0] += feed[i][0];
                buf[i][1] += feed[i][1];
            }
        }

        // 3. Execute nodes in topological order, applying PDC delay lines on outgoing edges.
        let master_id = self.master;
        let soft_clip_master = self.soft_clip_master;

        for &node_id in &state.plan.order {
            let u = node_id.0;
            let node = self.nodes[u];

            // Run node DSP callback if not muted and not bypassed.
            if !node.mute && !node.bypass {
                processor(node_id, &mut state.node_buffers[u][..block_len]);
            }

            // Apply node gain or mute.
            if node.mute {
                for s in &mut state.node_buffers[u][..block_len] {
                    *s = [0.0, 0.0];
                }
            } else if (node.gain - 1.0).abs() > f32::EPSILON {
                let g = node.gain;
                for s in &mut state.node_buffers[u][..block_len] {
                    s[0] *= g;
                    s[1] *= g;
                }
            }

            // Apply soft-clip protection on master bus if enabled.
            if soft_clip_master && master_id == Some(node_id) {
                for s in &mut state.node_buffers[u][..block_len] {
                    *s = soft_clip_stereo(*s);
                }
            }

            // Route to downstream buses with PDC delay compensation.
            for &edge_idx in &state.outgoing[u] {
                let edge = self.edges[edge_idx];
                let v = edge.to.0;
                let send_gain = edge.send_gain;
                let dl = &mut state.delay_lines[edge_idx];

                // Safe disjoint-index access via split_at_mut (u != v guaranteed by DAG).
                if u < v {
                    let (left, right) = state.node_buffers.split_at_mut(v);
                    let src = &left[u][..block_len];
                    let dst = &mut right[0][..block_len];
                    if dl.delay_samples() == 0 {
                        for i in 0..block_len {
                            dst[i][0] += src[i][0] * send_gain;
                            dst[i][1] += src[i][1] * send_gain;
                        }
                    } else {
                        for i in 0..block_len {
                            let delayed = dl.process_sample(src[i]);
                            dst[i][0] += delayed[0] * send_gain;
                            dst[i][1] += delayed[1] * send_gain;
                        }
                    }
                } else {
                    let (left, right) = state.node_buffers.split_at_mut(u);
                    let dst = &mut left[v][..block_len];
                    let src = &right[0][..block_len];
                    if dl.delay_samples() == 0 {
                        for i in 0..block_len {
                            dst[i][0] += src[i][0] * send_gain;
                            dst[i][1] += src[i][1] * send_gain;
                        }
                    } else {
                        for i in 0..block_len {
                            let delayed = dl.process_sample(src[i]);
                            dst[i][0] += delayed[0] * send_gain;
                            dst[i][1] += delayed[1] * send_gain;
                        }
                    }
                }
            }
        }

        if let Some(m) = master_id {
            Ok(&state.node_buffers[m.0][..block_len])
        } else {
            Ok(&[])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Helper: simulates a plugin with exact `delay` samples of internal latency.
    struct FixedLatencyPlugin {
        buf: Vec<StereoSample>,
        pos: usize,
    }

    impl FixedLatencyPlugin {
        fn new(delay: usize) -> Self {
            Self {
                buf: vec![[0.0, 0.0]; delay],
                pos: 0,
            }
        }

        fn process(&mut self, block: &mut [StereoSample]) {
            if self.buf.is_empty() {
                return;
            }
            let len = self.buf.len();
            for s in block.iter_mut() {
                let out = self.buf[self.pos];
                self.buf[self.pos] = *s;
                *s = out;
                self.pos = (self.pos + 1) % len;
            }
        }
    }

    #[test]
    fn topological_order_and_cycle_rejection() {
        // Valid DAG: a -> b -> d, a -> c -> d
        let mut g = AudioGraph::new();
        let a = g.add_node(0);
        let b = g.add_node(0);
        let c = g.add_node(0);
        let d = g.add_node(0);
        g.connect(a, b, 1.0).unwrap();
        g.connect(a, c, 1.0).unwrap();
        g.connect(b, d, 1.0).unwrap();
        g.connect(c, d, 1.0).unwrap();

        let plan = g.compile(64).unwrap();
        assert_eq!(plan.order, vec![a, b, c, d]);

        // Introduce a cycle d -> a and verify rejection.
        g.connect(d, a, 1.0).unwrap();
        assert_eq!(g.compile(64), Err(GraphError::CycleDetected));

        // Self-loop rejection.
        let mut g2 = AudioGraph::new();
        let x = g2.add_node(0);
        g2.connect(x, x, 1.0).unwrap();
        assert_eq!(g2.compile(64), Err(GraphError::CycleDetected));
    }

    #[test]
    fn parallel_bus_pdc_keeps_drums_and_vocals_phase_coherent() {
        let mut g = AudioGraph::new();
        let drums = g.add_node(0); // Fast branch: 0 samples latency
        let vocals = g.add_node(64); // Slow branch: 64 samples lookahead plugin
        let master = g.add_node(0);

        g.connect(drums, master, 0.5).unwrap();
        g.connect(vocals, master, 0.5).unwrap();
        g.set_master(master).unwrap();
        g.set_soft_clip_master(false); // Exact linear sum check

        let plan = g.compile(128).unwrap();
        assert_eq!(plan.total_graph_latency, 64);
        assert_eq!(g.edge_delay_samples(drums, master), Some(64));
        assert_eq!(g.edge_delay_samples(vocals, master), Some(0));

        // Feed a unit impulse at sample 0 into both drums and vocals.
        let mut impulse = vec![[0.0, 0.0]; 128];
        impulse[0] = [1.0, -1.0];

        let mut vocal_plugin = FixedLatencyPlugin::new(64);
        let out = g
            .process_block(&[(drums, &impulse), (vocals, &impulse)], 128, |id, buf| {
                if id == vocals {
                    vocal_plugin.process(buf);
                }
            })
            .unwrap();

        // Both impulses must arrive phase-coherent at sample 64 (0.5 + 0.5 = 1.0).
        for (i, &sample) in out.iter().enumerate() {
            if i == 64 {
                assert!((sample[0] - 1.0).abs() < 1e-6, "left at 64: {}", sample[0]);
                assert!((sample[1] + 1.0).abs() < 1e-6, "right at 64: {}", sample[1]);
            } else {
                assert!(sample[0].abs() < 1e-6, "unexpected energy at {}: {}", i, sample[0]);
                assert!(sample[1].abs() < 1e-6, "unexpected energy at {}: {}", i, sample[1]);
            }
        }
    }

    #[test]
    fn diamond_dag_multi_stage_pdc_alignment() {
        // Source -> A (10) -> C (5) -> Master
        // Source -> B (3) -> Master
        // Longest path to Master is 15 samples; B->Master needs 12 samples of PDC.
        let mut g = AudioGraph::new();
        let src = g.add_node(0);
        let a = g.add_node(10);
        let b = g.add_node(3);
        let c = g.add_node(5);
        let master = g.add_node(0);

        g.connect(src, a, 1.0).unwrap();
        g.connect(a, c, 1.0).unwrap();
        g.connect(c, master, 0.5).unwrap();
        g.connect(src, b, 1.0).unwrap();
        g.connect(b, master, 0.5).unwrap();
        g.set_master(master).unwrap();
        g.set_soft_clip_master(false);

        let plan = g.compile(32).unwrap();
        assert_eq!(plan.total_graph_latency, 15);
        assert_eq!(g.edge_delay_samples(b, master), Some(12));
        assert_eq!(g.edge_delay_samples(c, master), Some(0));

        let mut pa = FixedLatencyPlugin::new(10);
        let mut pb = FixedLatencyPlugin::new(3);
        let mut pc = FixedLatencyPlugin::new(5);

        let mut impulse = vec![[0.0, 0.0]; 32];
        impulse[0] = [1.0, 1.0];

        let out = g
            .process_block(&[(src, &impulse)], 32, |id, buf| {
                if id == a {
                    pa.process(buf);
                } else if id == b {
                    pb.process(buf);
                } else if id == c {
                    pc.process(buf);
                }
            })
            .unwrap();

        assert!((out[15][0] - 1.0).abs() < 1e-6);
        assert!((out[15][1] - 1.0).abs() < 1e-6);
        for (i, s) in out.iter().enumerate() {
            if i != 15 {
                assert!(s[0].abs() < 1e-6);
            }
        }
    }

    #[test]
    fn bus_summing_soft_clip_protection() {
        let mut g = AudioGraph::new();
        let bus1 = g.add_node(0);
        let bus2 = g.add_node(0);
        let master = g.add_node(0);

        g.connect(bus1, master, 1.0).unwrap();
        g.connect(bus2, master, 1.0).unwrap();
        g.set_master(master).unwrap();
        g.set_soft_clip_master(true);
        g.compile(4).unwrap();

        let hot1 = [[4.0, -4.0], [0.5, -0.5], [1.5, -1.5], [0.0, 0.0]];
        let hot2 = [[4.0, -4.0], [0.5, -0.5], [1.5, -1.5], [0.0, 0.0]];

        let out = g
            .process_block(&[(bus1, &hot1), (bus2, &hot2)], 4, |_, _| {})
            .unwrap();

        // +8.0 / -8.0 saturate cleanly at +/-1.0.
        assert_eq!(out[0], [1.0, -1.0]);
        // +1.0 / -1.0 soft-clip smoothly (< 1.0, > 0.7).
        assert!(out[1][0] > 0.75 && out[1][0] < 1.0);
        assert!((out[1][0] + out[1][1]).abs() < 1e-6);
        // +3.0 / -3.0 hit boundary cleanly.
        assert_eq!(out[2], [1.0, -1.0]);
        // 0.0 remains 0.0.
        assert_eq!(out[3], [0.0, 0.0]);
        // NaN safety.
        assert_eq!(soft_clip(f32::NAN), 0.0);
    }

    #[test]
    fn multi_block_continuity_and_bypass_latency_recompute() {
        let mut g = AudioGraph::new();
        let fast = g.add_node(0);
        let slow = g.add_node(25);
        let master = g.add_node(0);

        g.connect(fast, master, 0.5).unwrap();
        g.connect(slow, master, 0.5).unwrap();
        g.set_master(master).unwrap();
        g.set_soft_clip_master(false);
        g.compile(16).unwrap();

        let mut slow_fx = FixedLatencyPlugin::new(25);
        let mut block0 = [[0.0, 0.0]; 16];
        block0[0] = [1.0, 1.0];
        let silence = [[0.0, 0.0]; 16];

        // Block 0 (samples 0..16): impulse has not arrived yet.
        let out0 = g
            .process_block(&[(fast, &block0), (slow, &block0)], 16, |id, buf| {
                if id == slow {
                    slow_fx.process(buf);
                }
            })
            .unwrap();
        assert!(out0.iter().all(|s| s[0].abs() < 1e-6));

        // Block 1 (samples 16..32): impulse arrives at local index 25 - 16 = 9.
        let out1 = g
            .process_block(&[(fast, &silence), (slow, &silence)], 16, |id, buf| {
                if id == slow {
                    slow_fx.process(buf);
                }
            })
            .unwrap();
        assert!((out1[9][0] - 1.0).abs() < 1e-6);

        // Bypassing slow node removes its latency on recompile.
        g.set_node_bypass(slow, true).unwrap();
        assert_eq!(g.process_block(&[], 16, |_, _| {}), Err(GraphError::NotCompiled));
        let plan = g.compile(16).unwrap();
        assert_eq!(plan.total_graph_latency, 0);
        assert_eq!(g.edge_delay_samples(fast, master), Some(0));
    }
}
