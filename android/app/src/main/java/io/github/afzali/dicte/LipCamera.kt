package io.github.afzali.dicte

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.CaptureResult
import android.hardware.camera2.TotalCaptureResult
import android.media.Image
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.util.Size
import android.view.Surface

/**
 * The front camera while the keyboard is open: finds the user's face and mouth and hands a small
 * grey picture of the mouth area, frame by frame, to whoever reads the lips.
 *
 * Frames are looked at in memory and dropped. Nothing is stored and nothing leaves the phone (the
 * app has no internet permission). Uses only the platform's own camera and face detection.
 */
class LipCamera(private val context: Context, private val listener: Listener) {
    /** What the camera saw over the last moment. */
    data class Stats(
        val framesPerSecond: Float,
        /** False when this phone's camera cannot find faces at all; [face] then says nothing. */
        val findsFaces: Boolean,
        val face: Boolean,
        /** The camera gave the mouth's own position (not every phone does). */
        val mouth: Boolean,
        /** Movement of the mouth area as [Listener.onMouthFrame] judged it, averaged. */
        val motion: Float,
    )

    interface Listener {
        /**
         * Every frame, ON THE CAMERA THREAD: the mouth picture ([GRID_X] x [GRID_Y] grey values, row
         * by row), or null when no face is in view, taken at [atMs] (elapsed real time). [crop] is
         * the same area in detail ([CROP] x [CROP] grey values) when [wantCrops] is set; its array is
         * reused for the next frame. Returns how much the mouth moved, for [Stats.motion].
         */
        fun onMouthFrame(grid: ByteArray?, crop: ByteArray?, atMs: Long): Float

        fun onCamera(stats: Stats)

        /** The camera could not be used; it is closed. */
        fun onCameraError(message: String)
    }

    private val main = Handler(Looper.getMainLooper())
    private var thread: HandlerThread? = null
    private var worker: Handler? = null
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var reader: ImageReader? = null
    private var preview: Surface? = null

    @Volatile
    private var closed = true

    // Written by the capture results, read by the frame analysis; both on the worker thread.
    private var faceMode = CameraMetadata.STATISTICS_FACE_DETECT_MODE_OFF
    private var region: Rect? = null
    private var faceSeen = false
    private var mouthSeen = false
    private var frames = 0
    private var motionSum = 0f
    private var motionFrames = 0
    private var reportedAt = 0L

    val isOpen: Boolean
        get() = !closed

    /** Also hand over a detailed picture of the mouth area with every frame (for recording). */
    @Volatile
    var wantCrops = false

    /** How the sensor is turned relative to the phone held upright, in degrees clockwise. */
    @Volatile
    var sensorOrientation = 0
        private set

    /** True when the watched area is centred on the mouth; false when it is the whole face. */
    @Volatile
    var onMouth = false
        private set

    private val crop = ByteArray(CROP * CROP)

    /** Opens the front camera. [texture], if given, shows the picture (a small preview). */
    fun start(texture: SurfaceTexture?) {
        if (!closed) return
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            listener.onCameraError("no camera permission")
            return
        }
        closed = false
        val thread = HandlerThread("dicte-camera").also { it.start() }
        val worker = Handler(thread.looper)
        this.thread = thread
        this.worker = worker
        try {
            val manager = context.getSystemService(CameraManager::class.java)
            val id = manager.cameraIdList.firstOrNull {
                manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == CameraMetadata.LENS_FACING_FRONT
            } ?: return fail("this phone has no front camera")
            val traits = manager.getCameraCharacteristics(id)
            val modes = traits.get(CameraCharacteristics.STATISTICS_INFO_AVAILABLE_FACE_DETECT_MODES) ?: IntArray(0)
            faceMode = when {
                CameraMetadata.STATISTICS_FACE_DETECT_MODE_FULL in modes -> CameraMetadata.STATISTICS_FACE_DETECT_MODE_FULL
                CameraMetadata.STATISTICS_FACE_DETECT_MODE_SIMPLE in modes -> CameraMetadata.STATISTICS_FACE_DETECT_MODE_SIMPLE
                else -> CameraMetadata.STATISTICS_FACE_DETECT_MODE_OFF
            }
            val active = traits.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
            sensorOrientation = traits.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
            // A modest 4:3 picture: enough detail in the mouth area, and the phone stays cool.
            val sizes = traits.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)?.getOutputSizes(ImageFormat.YUV_420_888).orEmpty()
            val size = sizes.filter { it.width * 3 == it.height * 4 && it.width >= 640 }.minByOrNull { it.width } ?: Size(640, 480)
            val reader = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 2)
            this.reader = reader
            reader.setOnImageAvailableListener({ source ->
                val image = try {
                    source.acquireLatestImage()
                } catch (e: IllegalStateException) {
                    null
                }
                if (image != null) {
                    try {
                        if (!closed) look(image)
                    } finally {
                        image.close()
                    }
                }
            }, worker)
            if (texture != null) {
                texture.setDefaultBufferSize(size.width, size.height)
                preview = Surface(texture)
            }
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (closed) return camera.close()
                    device = camera
                    begin(camera, size, active)
                }

                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    fail("the camera was taken by another app")
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    fail(
                        when (error) {
                            ERROR_CAMERA_IN_USE -> "the camera is in use"
                            ERROR_MAX_CAMERAS_IN_USE -> "too many cameras are open"
                            ERROR_CAMERA_DISABLED -> "the system does not let a keyboard use the camera (disabled)"
                            ERROR_CAMERA_DEVICE -> "the camera failed (device error)"
                            ERROR_CAMERA_SERVICE -> "the camera failed (service error)"
                            else -> "the camera failed (error $error)"
                        }
                    )
                }
            }, worker)
        } catch (e: CameraAccessException) {
            fail("the system refused the camera: ${e.message} (reason ${e.reason})")
        } catch (e: SecurityException) {
            fail("the system refused the camera: ${e.message}")
        } catch (e: RuntimeException) {
            fail("the camera could not be opened: ${e.message}")
        }
    }

    fun stop() {
        if (closed) return
        closed = true
        runCatching { session?.close() }
        runCatching { device?.close() }
        runCatching { reader?.close() }
        runCatching { preview?.release() }
        thread?.quitSafely()
        session = null
        device = null
        reader = null
        preview = null
        thread = null
        worker = null
        region = null
    }

    private fun fail(message: String) {
        main.post {
            if (!closed) {
                stop()
                listener.onCameraError(message)
            }
        }
    }

    private fun begin(camera: CameraDevice, size: Size, active: Rect?) {
        val reader = reader ?: return
        val targets = listOfNotNull(reader.surface, preview)
        val results = object : CameraCaptureSession.CaptureCallback() {
            override fun onCaptureCompleted(session: CameraCaptureSession, request: CaptureRequest, result: TotalCaptureResult) {
                locate(result, size, active)
            }
        }
        try {
            @Suppress("DEPRECATION")
            camera.createCaptureSession(targets, object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(configured: CameraCaptureSession) {
                    if (closed) return
                    session = configured
                    try {
                        val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
                        targets.forEach { request.addTarget(it) }
                        request.set(CaptureRequest.STATISTICS_FACE_DETECT_MODE, faceMode)
                        configured.setRepeatingRequest(request.build(), results, worker)
                    } catch (e: CameraAccessException) {
                        fail("the camera stopped: ${e.message} (reason ${e.reason})")
                    } catch (e: RuntimeException) {
                        fail("the camera stopped: ${e.message}")
                    }
                }

                override fun onConfigureFailed(failed: CameraCaptureSession) {
                    fail("the camera could not start a session")
                }
            }, worker)
        } catch (e: CameraAccessException) {
            fail("the camera could not start: ${e.message} (reason ${e.reason})")
        } catch (e: RuntimeException) {
            fail("the camera could not start: ${e.message}")
        }
    }

    /** Where to look in the picture: around the mouth if the camera gives it, else the face. */
    private fun locate(result: CaptureResult, size: Size, active: Rect?) {
        if (faceMode == CameraMetadata.STATISTICS_FACE_DETECT_MODE_OFF) {
            // No face detection on this phone: watch the middle of the picture.
            region = Rect(size.width / 4, size.height / 4, size.width * 3 / 4, size.height * 3 / 4)
            return
        }
        val face = result.get(CaptureResult.STATISTICS_FACES)?.maxByOrNull { it.bounds.width() * it.bounds.height() }
        // Faces come in sensor coordinates; the picture shows the crop region of the sensor.
        val shown = result.get(CaptureResult.SCALER_CROP_REGION) ?: active
        if (face == null || shown == null || shown.width() <= 0 || shown.height() <= 0) {
            faceSeen = false
            mouthSeen = false
            region = null
            return
        }
        val mouth = face.mouthPosition
        val area = if (mouth != null) {
            val half = (face.bounds.width() * 0.3f).toInt()
            Rect(mouth.x - half, mouth.y - half, mouth.x + half, mouth.y + half)
        } else {
            Rect(face.bounds)
        }
        val sx = size.width.toFloat() / shown.width()
        val sy = size.height.toFloat() / shown.height()
        val mapped = Rect(
            ((area.left - shown.left) * sx).toInt().coerceIn(0, size.width - 1),
            ((area.top - shown.top) * sy).toInt().coerceIn(0, size.height - 1),
            ((area.right - shown.left) * sx).toInt().coerceIn(0, size.width),
            ((area.bottom - shown.top) * sy).toInt().coerceIn(0, size.height),
        )
        faceSeen = true
        mouthSeen = mouth != null
        onMouth = mouth != null
        region = if (mapped.width() >= GRID_X && mapped.height() >= GRID_Y) mapped else null
    }

    /** Cuts the mouth picture out of a frame, hands it on, and reports figures now and then. */
    private fun look(image: Image) {
        frames++
        val time = SystemClock.elapsedRealtime()
        val area = region
        val grid = if (area == null) null else {
            val plane = image.planes[0]
            val pixels = plane.buffer
            val limit = pixels.limit()
            val out = ByteArray(GRID_X * GRID_Y)
            for (gy in 0 until GRID_Y) {
                for (gx in 0 until GRID_X) {
                    // Four samples per cell, so a cell is an average and not one noisy pixel.
                    var sum = 0
                    for (quarter in 0 until 4) {
                        val x = area.left + (gx * 4 + 1 + (quarter and 1) * 2) * area.width() / (GRID_X * 4)
                        val y = area.top + (gy * 4 + 1 + (quarter shr 1) * 2) * area.height() / (GRID_Y * 4)
                        val at = y * plane.rowStride + x * plane.pixelStride
                        if (at < limit) sum += pixels.get(at).toInt() and 0xff
                    }
                    out[gy * GRID_X + gx] = (sum / 4).toByte()
                }
            }
            out
        }
        val detail = if (area != null && wantCrops) {
            val plane = image.planes[0]
            val pixels = plane.buffer
            val limit = pixels.limit()
            for (cy in 0 until CROP) {
                val y = area.top + (cy * 2 + 1) * area.height() / (CROP * 2)
                for (cx in 0 until CROP) {
                    val x = area.left + (cx * 2 + 1) * area.width() / (CROP * 2)
                    val at = y * plane.rowStride + x * plane.pixelStride
                    crop[cy * CROP + cx] = if (at < limit) pixels.get(at) else 0
                }
            }
            crop
        } else {
            null
        }
        val motion = listener.onMouthFrame(grid, detail, time)
        if (grid != null) {
            motionSum += motion
            motionFrames++
        }
        if (reportedAt == 0L) reportedAt = time
        val elapsed = time - reportedAt
        if (elapsed >= REPORT_MS) {
            val stats = Stats(
                framesPerSecond = frames * 1000f / elapsed,
                findsFaces = faceMode != CameraMetadata.STATISTICS_FACE_DETECT_MODE_OFF,
                face = faceSeen,
                mouth = mouthSeen,
                motion = if (motionFrames > 0) motionSum / motionFrames else 0f,
            )
            frames = 0
            motionSum = 0f
            motionFrames = 0
            reportedAt = time
            main.post { if (!closed) listener.onCamera(stats) }
        }
    }

    companion object {
        /** Size of the mouth picture; the native side (`dicte-visual`) expects exactly this. */
        const val GRID_X = 24
        const val GRID_Y = 16

        /** Side of the detailed mouth picture kept for teaching a model. */
        const val CROP = 96
        private const val REPORT_MS = 300L
    }
}
