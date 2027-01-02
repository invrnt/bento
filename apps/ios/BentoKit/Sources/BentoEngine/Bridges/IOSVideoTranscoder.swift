import AVFoundation
import BentoFFI
import CoreMedia
import Foundation

/// What `transcode_video` returns: the written copy as read back from the file.
struct TranscodeResult: Equatable, Sendable {
    var width: Int
    var height: Int
    var durationMs: Int64
    var sizeBytes: Int64
}

/// Makes playback copies (`architecture/video-playback-copies.md` §2) with `AVAssetReader` → `AVAssetWriter`:
/// H.264 High at the spec bitrate through VideoToolbox, the short side scaled down to 720 (never up) and rotation
/// applied to the pixels, frame rate capped, HDR tone-mapped to SDR (a Rec. 709 video composition; AVFoundation
/// tone-maps when the composition's color space is SDR), AAC up to `max_audio_passthrough` copied and other audio
/// encoded to AAC (3–6 channels mixed down to stereo), MP4 with `moov` first (`shouldOptimizeForNetworkUse`).
///
/// The calling engine thread blocks until the export ends, fails, or the deadline passes; a timeout cancels the
/// reader and the writer and fails with `io`. Never logs the source or output path.
final class IOSVideoTranscoder: @unchecked Sendable {
    private let probeTimeout: TimeInterval = 60
    private let finishTimeout: TimeInterval = 120

    /// What the export needs to know about the source, read with the async loaders.
    private struct Probe {
        var video: AVAssetTrack
        var audio: AVAssetTrack?
        var audioFormat: CMFormatDescription?
        var naturalSize: CGSize
        var transform: CGAffineTransform
        var frameRate: Float
        var duration: CMTime
        var audioIsAAC: Bool
        var audioBitrate: Int?
        var audioChannels: Int
        var audioSampleRate: Double
        var isComposition: Bool
    }

    func transcode(asset: AVAsset, output: URL, spec: TranscodeSpec, deadline: Date) throws -> TranscodeResult {
        let probe = try probe(asset, deadline: deadline)
        let display = CGRect(origin: .zero, size: probe.naturalSize).applying(probe.transform)
        let displayWidth = Int(abs(display.width).rounded())
        let displayHeight = Int(abs(display.height).rounded())
        guard displayWidth > 0, displayHeight > 0 else { throw BridgeFailure.error(BridgeCode.transcodeUnsupported) }
        var audio: (isAAC: Bool, bitrate: Int?, channels: Int)?
        if probe.audio != nil {
            audio = (isAAC: probe.audioIsAAC, bitrate: probe.audioBitrate, channels: probe.audioChannels)
        }
        let plan = TranscodeMath.plan(
            displayWidth: displayWidth,
            displayHeight: displayHeight,
            sourceFps: probe.frameRate > 0 ? probe.frameRate : nil,
            audio: audio,
            // Time-mapped compositions (slow motion) need their audio decoded to follow the new timing.
            canPassAudioThrough: !probe.isComposition && probe.audioFormat != nil,
            spec: spec
        )

        let partial = output.deletingLastPathComponent()
            .appendingPathComponent(".\(output.deletingPathExtension().lastPathComponent).partial.mp4")
        try? FileManager.default.removeItem(at: partial)
        defer { try? FileManager.default.removeItem(at: partial) }

        try export(asset: asset, probe: probe, plan: plan, spec: spec, display: display, to: partial,
                   deadline: deadline)
        let result = try readBack(partial, deadline: deadline)
        try replaceFile(output, with: partial)
        return result
    }

    // MARK: Probe

    private func probe(_ asset: AVAsset, deadline: Date) throws -> Probe {
        let boxed = Unchecked(asset)
        let probed: Unchecked<Probe> = try Blocking.wait(timeout: min(probeTimeout, remaining(deadline))) {
            let asset = boxed.value
            let readable: Bool
            do {
                readable = try await asset.load(.isReadable)
            } catch {
                throw BridgeFailure.error(IOSMediaTools.code(for: error, fallback: BridgeCode.transcodeUnsupported))
            }
            guard readable, let video = try await asset.loadTracks(withMediaType: .video).first else {
                throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
            }
            let (size, transform, rate) = try await video.load(.naturalSize, .preferredTransform, .nominalFrameRate)
            let duration = try await asset.load(.duration)
            var probe = Probe(video: video, audio: nil, audioFormat: nil, naturalSize: size, transform: transform,
                              frameRate: rate, duration: duration, audioIsAAC: false, audioBitrate: nil,
                              audioChannels: 2, audioSampleRate: 48_000, isComposition: asset is AVComposition)
            if let audio = try await asset.loadTracks(withMediaType: .audio).first {
                let (dataRate, formats) = try await audio.load(.estimatedDataRate, .formatDescriptions)
                probe.audio = audio
                probe.audioBitrate = dataRate > 0 ? Int(dataRate) : nil
                if let format = formats.first,
                   let description = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee {
                    probe.audioFormat = format
                    probe.audioIsAAC = description.mFormatID == kAudioFormatMPEG4AAC
                    probe.audioChannels = Int(description.mChannelsPerFrame)
                    probe.audioSampleRate = description.mSampleRate
                }
            }
            return Unchecked(probe)
        }
        guard probed.value.duration.isNumeric, probed.value.duration.seconds > 0 else {
            throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
        }
        return probed.value
    }

    // MARK: Export

    private func export(asset: AVAsset, probe: Probe, plan: TranscodePlan, spec: TranscodeSpec, display: CGRect,
                        to partial: URL, deadline: Date) throws {
        let reader: AVAssetReader
        let writer: AVAssetWriter
        do {
            reader = try AVAssetReader(asset: asset)
            writer = try AVAssetWriter(outputURL: partial, fileType: .mp4)
        } catch {
            throw BridgeFailure.error(IOSMediaTools.code(for: error, fallback: BridgeCode.transcodeUnsupported))
        }
        writer.shouldOptimizeForNetworkUse = true

        // Video: a composition renders the display orientation at the output size and frame rate, in Rec. 709 SDR.
        let composition = AVMutableVideoComposition()
        composition.renderSize = CGSize(width: plan.output.width, height: plan.output.height)
        composition.frameDuration = CMTime(value: 1, timescale: CMTimeScale(max(1, plan.frameRate)))
        composition.colorPrimaries = AVVideoColorPrimaries_ITU_R_709_2
        composition.colorTransferFunction = AVVideoTransferFunction_ITU_R_709_2
        composition.colorYCbCrMatrix = AVVideoYCbCrMatrix_ITU_R_709_2
        let instruction = AVMutableVideoCompositionInstruction()
        instruction.timeRange = CMTimeRange(start: .zero, duration: probe.duration)
        let layer = AVMutableVideoCompositionLayerInstruction(assetTrack: probe.video)
        let placed = probe.transform.concatenating(CGAffineTransform(translationX: -display.minX, y: -display.minY))
        let scale = CGAffineTransform(scaleX: CGFloat(plan.output.width) / abs(display.width),
                                      y: CGFloat(plan.output.height) / abs(display.height))
        layer.setTransform(placed.concatenating(scale), at: .zero)
        instruction.layerInstructions = [layer]
        composition.instructions = [instruction]

        let videoOutput = AVAssetReaderVideoCompositionOutput(
            videoTracks: [probe.video],
            videoSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
        )
        videoOutput.videoComposition = composition
        videoOutput.alwaysCopiesSampleData = false
        let rec709: [String: Any] = [
            AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2,
            AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
            AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2,
        ]
        let videoSettings: [String: Any] = [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: plan.output.width,
            AVVideoHeightKey: plan.output.height,
            AVVideoColorPropertiesKey: rec709,
            AVVideoCompressionPropertiesKey: [
                AVVideoAverageBitRateKey: spec.videoBitrate,
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
                AVVideoH264EntropyModeKey: AVVideoH264EntropyModeCABAC,
                AVVideoExpectedSourceFrameRateKey: plan.frameRate,
                AVVideoMaxKeyFrameIntervalDurationKey: 2,
                AVVideoAllowFrameReorderingKey: true,
            ] as [String: Any],
        ]
        guard writer.canApply(outputSettings: videoSettings, forMediaType: .video) else {
            throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
        }
        let videoInput = AVAssetWriterInput(mediaType: .video, outputSettings: videoSettings)
        videoInput.expectsMediaDataInRealTime = false
        guard reader.canAdd(videoOutput), writer.canAdd(videoInput) else {
            throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
        }
        reader.add(videoOutput)
        writer.add(videoInput)
        var pumps = [SamplePump(output: videoOutput, input: videoInput, label: "dev.bento.transcode.video")]

        if let audio = probe.audio, let audioPump = try audioPump(audio, probe: probe, plan: plan, spec: spec,
                                                                  reader: reader, writer: writer) {
            pumps.append(audioPump)
        }

        guard reader.startReading() else {
            throw BridgeFailure.error(IOSMediaTools.code(for: reader.error ?? CancellationError(),
                                                         fallback: BridgeCode.transcodeUnsupported))
        }
        guard writer.startWriting() else {
            reader.cancelReading()
            throw BridgeFailure.error(Self.writerCode(writer.error))
        }
        writer.startSession(atSourceTime: .zero)

        let group = DispatchGroup()
        let cancelled = AtomicFlag()
        pumps.forEach { $0.start(group: group, cancelled: cancelled) }
        if group.wait(timeout: .now() + remaining(deadline)) == .timedOut {
            cancelled.set()
            reader.cancelReading()
            writer.cancelWriting()
            _ = group.wait(timeout: .now() + 10)
            throw BridgeFailure.error(BridgeCode.io)
        }
        if reader.status == .failed || writer.status == .failed {
            let readerError = reader.status == .failed ? reader.error : nil
            let writerError = writer.status == .failed ? writer.error : nil
            reader.cancelReading()
            writer.cancelWriting()
            if let readerError {
                throw BridgeFailure.error(IOSMediaTools.code(for: readerError,
                                                             fallback: BridgeCode.transcodeUnsupported))
            }
            throw BridgeFailure.error(Self.writerCode(writerError))
        }

        let finished = DispatchSemaphore(value: 0)
        writer.finishWriting { finished.signal() }
        guard finished.wait(timeout: .now() + finishTimeout) == .success else {
            writer.cancelWriting()
            throw BridgeFailure.error(BridgeCode.io)
        }
        guard writer.status == .completed else { throw BridgeFailure.error(Self.writerCode(writer.error)) }
    }

    /// The audio side: the AAC track copied as it is, or decoded (mixed to ≤ 2 channels) and encoded to AAC.
    private func audioPump(_ audio: AVAssetTrack, probe: Probe, plan: TranscodePlan, spec: TranscodeSpec,
                           reader: AVAssetReader, writer: AVAssetWriter) throws -> SamplePump? {
        let output: AVAssetReaderOutput
        let input: AVAssetWriterInput
        if plan.audioPassthrough, let format = probe.audioFormat {
            output = AVAssetReaderTrackOutput(track: audio, outputSettings: nil)
            input = AVAssetWriterInput(mediaType: .audio, outputSettings: nil, sourceFormatHint: format)
        } else {
            let sampleRate: Double = probe.audioSampleRate == 44_100 ? 44_100 : 48_000
            let channels = plan.audioChannels
            var layout = AudioChannelLayout()
            layout.mChannelLayoutTag = channels == 1 ? kAudioChannelLayoutTag_Mono : kAudioChannelLayoutTag_Stereo
            let layoutData = Data(bytes: &layout, count: MemoryLayout<AudioChannelLayout>.size)
            let mix = AVAssetReaderAudioMixOutput(audioTracks: [audio], audioSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false,
                AVLinearPCMIsBigEndianKey: false,
                AVLinearPCMIsNonInterleaved: false,
                AVSampleRateKey: sampleRate,
                AVNumberOfChannelsKey: channels,
                AVChannelLayoutKey: layoutData,
            ])
            output = mix
            let settings: [String: Any] = [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVSampleRateKey: sampleRate,
                AVNumberOfChannelsKey: channels,
                AVEncoderBitRateKey: min(spec.audioBitrate, channels == 1 ? 160_000 : 320_000),
                AVChannelLayoutKey: layoutData,
            ]
            guard writer.canApply(outputSettings: settings, forMediaType: .audio) else {
                throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
            }
            input = AVAssetWriterInput(mediaType: .audio, outputSettings: settings)
        }
        output.alwaysCopiesSampleData = false
        input.expectsMediaDataInRealTime = false
        guard reader.canAdd(output), writer.canAdd(input) else {
            throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
        }
        reader.add(output)
        writer.add(input)
        return SamplePump(output: output, input: input, label: "dev.bento.transcode.audio")
    }

    // MARK: Result

    private struct WrittenFacts: Sendable {
        var width: Int
        var height: Int
        var durationMs: Int64
        var isH264: Bool
    }

    private func readBack(_ file: URL, deadline: Date) throws -> TranscodeResult {
        let asset = Unchecked(AVURLAsset(url: file))
        let facts: WrittenFacts = try Blocking.wait(timeout: min(probeTimeout, max(5, remaining(deadline)))) {
            guard let track = try await asset.value.loadTracks(withMediaType: .video).first else {
                throw BridgeFailure.error(BridgeCode.io)
            }
            let (size, transform, formats) = try await track.load(.naturalSize, .preferredTransform,
                                                                  .formatDescriptions)
            let duration = try await asset.value.load(.duration)
            let display = size.applying(transform)
            let codec = formats.first.map { CMFormatDescriptionGetMediaSubType($0) }
            return WrittenFacts(
                width: Int(abs(display.width).rounded()),
                height: Int(abs(display.height).rounded()),
                durationMs: duration.isNumeric ? Int64((duration.seconds * 1000).rounded()) : 0,
                isH264: codec == kCMVideoCodecType_H264
            )
        }
        guard facts.isH264 else { throw BridgeFailure.error(BridgeCode.transcodeUnsupported) }
        let size = (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?.int64Value ?? 0
        guard facts.width > 0, facts.height > 0, facts.durationMs > 0, size > 0 else {
            throw BridgeFailure.error(BridgeCode.io)
        }
        return TranscodeResult(width: facts.width, height: facts.height, durationMs: facts.durationMs,
                               sizeBytes: size)
    }

    private func remaining(_ deadline: Date) -> TimeInterval { max(0.001, deadline.timeIntervalSinceNow) }

    private static func writerCode(_ error: Error?) -> String {
        guard let error = error as? AVError else { return BridgeCode.io }
        switch error.code {
        case .encoderNotFound, .encoderTemporarilyUnavailable:
            return BridgeCode.transcodeUnsupported
        default:
            return BridgeCode.io
        }
    }
}

/// Moves samples from one reader output to one writer input on its own queue (Apple's
/// `requestMediaDataWhenReady` pattern); leaves `group` when the track is done, failed, or cancelled.
private final class SamplePump: @unchecked Sendable {
    private let output: AVAssetReaderOutput
    private let input: AVAssetWriterInput
    private let queue: DispatchQueue
    /// Touched only on `queue`.
    private var finished = false

    init(output: AVAssetReaderOutput, input: AVAssetWriterInput, label: String) {
        self.output = output
        self.input = input
        queue = DispatchQueue(label: label, qos: .utility)
    }

    func start(group: DispatchGroup, cancelled: AtomicFlag) {
        group.enter()
        input.requestMediaDataWhenReady(on: queue) { [self] in
            while !finished, input.isReadyForMoreMediaData {
                guard !cancelled.isSet, let sample = output.copyNextSampleBuffer(), input.append(sample) else {
                    finished = true
                    input.markAsFinished()
                    group.leave()
                    return
                }
            }
        }
    }
}
