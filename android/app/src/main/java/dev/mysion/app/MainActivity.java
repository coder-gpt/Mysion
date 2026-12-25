package dev.mysion.app;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Rect;
import android.media.ExifInterface;
import android.media.MediaMetadataRetriever;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.view.View;
import android.view.Window;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.core.content.FileProvider;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.google.androidgamesdk.GameActivity;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Thin shell: all UI is drawn by egui from Rust (libmysion.so). Runs full screen (immersive).
 * The Rust side calls the public methods below over JNI (see src/platform.rs).
 */
public class MainActivity extends GameActivity {
    static {
        System.loadLibrary("mysion");
    }

    private final ExecutorService io = Executors.newSingleThreadExecutor();

    private final ActivityResultLauncher<String[]> picker =
            registerForActivityResult(new ActivityResultContracts.OpenMultipleDocuments(), this::onPicked);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // Draw edge to edge; the app lifts its own composer above the keyboard (getImeHeight).
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        enterImmersive();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            enterImmersive(); // bars come back after the keyboard / a swipe; hide them again
        }
    }

    /** Hide the status and navigation bars. A swipe from the edge shows them briefly. */
    private void enterImmersive() {
        Window window = getWindow();
        WindowInsetsControllerCompat controller =
                WindowCompat.getInsetsController(window, window.getDecorView());
        controller.setSystemBarsBehavior(
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        controller.hide(WindowInsetsCompat.Type.systemBars());
    }

    // ------------------------------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------------------------------

    /** Height of the on-screen keyboard in pixels (0 when hidden). */
    public int getImeHeight() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsCompat w = ViewCompat.getRootWindowInsets(decor);
            if (w != null && w.isVisible(WindowInsetsCompat.Type.ime())) {
                return Math.max(0, w.getInsets(WindowInsetsCompat.Type.ime()).bottom);
            }
            return 0;
        }
        Rect r = new Rect();
        decor.getWindowVisibleDisplayFrame(r);
        int h = decor.getRootView().getHeight() - r.bottom;
        return h > decor.getRootView().getHeight() / 6 ? h : 0;
    }

    // ------------------------------------------------------------------------------------------
    // Clipboard and app updates
    // ------------------------------------------------------------------------------------------

    /** True in the Google Play flavor: no self-updating there (Play updates the app). */
    public boolean isStoreBuild() {
        return BuildConfig.STORE;
    }

    public void openUrl(String url) {
        runOnUiThread(() -> {
            try {
                if (url != null && url.startsWith("https://")) {
                    startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
                }
            } catch (Throwable ignored) {
            }
        });
    }

    public void copyText(String text) {
        runOnUiThread(() -> {
            android.content.ClipboardManager cm =
                    (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.setPrimaryClip(android.content.ClipData.newPlainText("Mysion", text));
            }
        });
    }

    /**
     * Hand a downloaded APK to the system installer. Returns false when the user first has to
     * allow installs from Mysion (the settings page is opened for them).
     */
    public boolean installApk(String path) {
        try {
            if (Build.VERSION.SDK_INT >= 26 && !getPackageManager().canRequestPackageInstalls()) {
                Intent s = new Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + getPackageName()));
                s.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                startActivity(s);
                return false;
            }
            Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", new File(path));
            Intent i = new Intent(Intent.ACTION_VIEW);
            i.setDataAndType(uri, "application/vnd.android.package-archive");
            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(i);
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    // ------------------------------------------------------------------------------------------
    // Clipboard read, gallery, camera
    // ------------------------------------------------------------------------------------------

    private final ActivityResultLauncher<String[]> permLauncher =
            registerForActivityResult(new ActivityResultContracts.RequestMultiplePermissions(), this::onPermissions);
    private final ActivityResultLauncher<androidx.activity.result.PickVisualMediaRequest> photoPicker =
            registerForActivityResult(new ActivityResultContracts.PickMultipleVisualMedia(20), this::onPicked);
    private final ActivityResultLauncher<Uri> cameraLauncher =
            registerForActivityResult(new ActivityResultContracts.TakePicture(), this::onCameraDone);
    private File cameraFile;
    private int pendingPerm = 0; // 1 = gallery, 2 = microphone

    public String getClipboardText() {
        final String[] out = {""};
        final Object lock = new Object();
        final boolean[] done = {false};
        runOnUiThread(() -> {
            try {
                android.content.ClipboardManager cm =
                        (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                if (cm != null && cm.hasPrimaryClip() && cm.getPrimaryClip().getItemCount() > 0) {
                    CharSequence t = cm.getPrimaryClip().getItemAt(0).coerceToText(this);
                    out[0] = t == null ? "" : t.toString();
                }
            } catch (Throwable ignored) {
            }
            synchronized (lock) {
                done[0] = true;
                lock.notifyAll();
            }
        });
        synchronized (lock) {
            long end = System.currentTimeMillis() + 1000;
            while (!done[0] && System.currentTimeMillis() < end) {
                try {
                    lock.wait(100);
                } catch (InterruptedException e) {
                    break;
                }
            }
        }
        return out[0];
    }

    private boolean hasGalleryAccess() {
        if (Build.VERSION.SDK_INT >= 33) {
            return checkSelfPermission(android.Manifest.permission.READ_MEDIA_IMAGES) == android.content.pm.PackageManager.PERMISSION_GRANTED;
        }
        return checkSelfPermission(android.Manifest.permission.READ_EXTERNAL_STORAGE) == android.content.pm.PackageManager.PERMISSION_GRANTED;
    }

    private void systemPhotoPicker() {
        runOnUiThread(() -> {
            try {
                photoPicker.launch(new androidx.activity.result.PickVisualMediaRequest.Builder()
                        .setMediaType(ActivityResultContracts.PickVisualMedia.ImageAndVideo.INSTANCE).build());
            } catch (Throwable t) {
                pickFiles();
            }
        });
    }

    private File galleryDir() {
        File d = new File(getFilesDir(), "gallery");
        d.mkdirs();
        return d;
    }

    /** Returns true when the in-app gallery will be filled (gallery/index.json), false for the system picker. */
    public boolean openGallery() {
        File d = galleryDir();
        new File(d, "index.json").delete();
        new File(d, "error.txt").delete();
        if (BuildConfig.STORE) {
            systemPhotoPicker();
            return false;
        }
        if (hasGalleryAccess()) {
            io.execute(this::buildGalleryIndex);
            return true;
        }
        pendingPerm = 1;
        runOnUiThread(() -> permLauncher.launch(Build.VERSION.SDK_INT >= 33
                ? new String[]{android.Manifest.permission.READ_MEDIA_IMAGES, android.Manifest.permission.READ_MEDIA_VIDEO}
                : new String[]{android.Manifest.permission.READ_EXTERNAL_STORAGE}));
        return true;
    }

    private void onPermissions(java.util.Map<String, Boolean> result) {
        int what = pendingPerm;
        pendingPerm = 0;
        if (what == 1) {
            if (hasGalleryAccess()) {
                io.execute(this::buildGalleryIndex);
            } else {
                try {
                    writeAtomic(new File(galleryDir(), "error.txt"), "Photo access was not allowed, so the phone's own photo picker opened instead.");
                } catch (Exception ignored) {
                }
                systemPhotoPicker();
            }
        } else if (what == 2) {
            boolean ok = checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED;
            if (ok) {
                startRecognizer();
            } else {
                voiceState = "denied";
            }
        }
    }

    private void buildGalleryIndex() {
        try {
            File d = galleryDir();
            JSONArray arr = new JSONArray();
            java.util.HashSet<String> keep = new java.util.HashSet<>();
            keep.add("index.json");
            keep.add("error.txt");
            String[] cols = {MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DISPLAY_NAME, MediaStore.MediaColumns.DATE_ADDED};
            Uri files = MediaStore.Files.getContentUri("external");
            String[] fcols = {MediaStore.Files.FileColumns._ID, MediaStore.Files.FileColumns.DISPLAY_NAME,
                    MediaStore.Files.FileColumns.MEDIA_TYPE, MediaStore.Files.FileColumns.DATE_ADDED};
            String sel = MediaStore.Files.FileColumns.MEDIA_TYPE + "=? OR " + MediaStore.Files.FileColumns.MEDIA_TYPE + "=?";
            String[] args = {String.valueOf(MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE), String.valueOf(MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO)};
            try (Cursor c = getContentResolver().query(files, fcols, sel, args, MediaStore.Files.FileColumns.DATE_ADDED + " DESC")) {
                int n = 0;
                while (c != null && c.moveToNext() && n < 150) {
                    long id = c.getLong(0);
                    String name = c.getString(1);
                    boolean video = c.getInt(2) == MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO;
                    Uri uri = android.content.ContentUris.withAppendedId(
                            video ? MediaStore.Video.Media.EXTERNAL_CONTENT_URI : MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id);
                    String tname = "t_" + (video ? "v" : "i") + id + ".jpg";
                    File t = new File(d, tname);
                    if (!t.exists()) {
                        makeGalleryThumb(uri, video, id, t);
                    }
                    keep.add(tname);
                    JSONObject o = new JSONObject();
                    o.put("uri", uri.toString());
                    o.put("kind", video ? "video" : "image");
                    o.put("thumb", t.exists() ? t.getAbsolutePath() : "");
                    o.put("name", name == null ? "" : name);
                    arr.put(o);
                    n++;
                }
            }
            File[] all = d.listFiles();
            if (all != null) {
                for (File f : all) {
                    if (!keep.contains(f.getName())) {
                        f.delete();
                    }
                }
            }
            writeAtomic(new File(d, "index.json"), arr.toString());
        } catch (Throwable t) {
            try {
                writeAtomic(new File(galleryDir(), "index.json"), "[]");
            } catch (Exception ignored) {
            }
        }
    }

    private void makeGalleryThumb(Uri uri, boolean video, long id, File out) {
        Bitmap b = null;
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                b = getContentResolver().loadThumbnail(uri, new android.util.Size(256, 256), null);
            } else if (video) {
                b = MediaStore.Video.Thumbnails.getThumbnail(getContentResolver(), id, MediaStore.Video.Thumbnails.MINI_KIND, null);
            } else {
                b = MediaStore.Images.Thumbnails.getThumbnail(getContentResolver(), id, MediaStore.Images.Thumbnails.MINI_KIND, null);
            }
        } catch (Throwable ignored) {
        }
        if (b == null) {
            return;
        }
        try {
            int side = Math.min(b.getWidth(), b.getHeight());
            Bitmap sq = Bitmap.createBitmap(b, (b.getWidth() - side) / 2, (b.getHeight() - side) / 2, side, side);
            Bitmap fin = Bitmap.createScaledBitmap(sq, 256, 256, true);
            try (OutputStream os = new FileOutputStream(out)) {
                fin.compress(Bitmap.CompressFormat.JPEG, 80, os);
            }
        } catch (Throwable ignored) {
        }
    }

    public void importUris(String joined) {
        if (joined == null || joined.isEmpty()) {
            return;
        }
        final String[] parts = joined.split("\n");
        io.execute(() -> {
            for (String s : parts) {
                try {
                    if (!s.isEmpty()) {
                        importOne(Uri.parse(s));
                    }
                } catch (Throwable ignored) {
                }
            }
        });
    }

    public void openCamera() {
        runOnUiThread(() -> {
            try {
                File dir = new File(getFilesDir(), "camera");
                dir.mkdirs();
                cameraFile = new File(dir, "shot_" + System.currentTimeMillis() + ".jpg");
                Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", cameraFile);
                cameraLauncher.launch(uri);
            } catch (Throwable t) {
                cameraFile = null;
            }
        });
    }

    private void onCameraDone(Boolean ok) {
        final File f = cameraFile;
        cameraFile = null;
        if (f == null) {
            return;
        }
        if (ok == null || !ok || !f.exists() || f.length() == 0) {
            f.delete();
            return;
        }
        io.execute(() -> {
            try {
                importOne(FileProvider.getUriForFile(this, getPackageName() + ".files", f));
            } catch (Throwable ignored) {
            }
            f.delete();
        });
    }

    // ------------------------------------------------------------------------------------------
    // Voice chat: Android speech recognition + text to speech
    // ------------------------------------------------------------------------------------------

    private volatile String voiceState = "idle";
    private volatile String voicePartial = "";
    private volatile String voiceFinal = "";
    private volatile String voiceError = "";
    private volatile float voiceRms = 0f;
    private SpeechRecognizer recognizer;
    private TextToSpeech tts;
    private boolean ttsReady = false;
    private int retries = 0;
    private int speakChunksLeft = 0;

    public boolean isVoiceAvailable() {
        return SpeechRecognizer.isRecognitionAvailable(this);
    }

    public void voiceStart() {
        voiceState = "listening";
        voicePartial = "";
        voiceFinal = "";
        voiceError = "";
        retries = 0;
        if (checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            voiceState = "permission";
            pendingPerm = 2;
            runOnUiThread(() -> permLauncher.launch(new String[]{android.Manifest.permission.RECORD_AUDIO}));
            return;
        }
        startRecognizer();
    }

    private void startRecognizer() {
        voiceState = "listening";
        runOnUiThread(() -> {
            try {
                if (recognizer != null) {
                    recognizer.destroy();
                }
                recognizer = SpeechRecognizer.createSpeechRecognizer(this);
                recognizer.setRecognitionListener(new RecognitionListener() {
                    public void onReadyForSpeech(Bundle p) {}
                    public void onBeginningOfSpeech() {}
                    public void onRmsChanged(float rms) {
                        voiceRms = Math.max(0f, Math.min(1f, (rms + 2f) / 12f));
                    }
                    public void onBufferReceived(byte[] b) {}
                    public void onEndOfSpeech() {}
                    public void onEvent(int t, Bundle b) {}
                    public void onPartialResults(Bundle b) {
                        ArrayList<String> r = b.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                        if (r != null && !r.isEmpty()) {
                            voicePartial = r.get(0);
                        }
                    }
                    public void onResults(Bundle b) {
                        ArrayList<String> r = b.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                        String t = r == null || r.isEmpty() ? "" : r.get(0);
                        if (t.trim().isEmpty()) {
                            restartOrFail(SpeechRecognizer.ERROR_NO_MATCH);
                        } else {
                            voiceFinal = t;
                        }
                    }
                    public void onError(int code) {
                        restartOrFail(code);
                    }
                });
                Intent i = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
                i.putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
                i.putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true);
                i.putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1);
                recognizer.startListening(i);
            } catch (Throwable t) {
                voiceError = "Speech recognition isn't working on this phone.";
                voiceState = "error";
            }
        });
    }

    private void restartOrFail(int code) {
        if (!"listening".equals(voiceState)) {
            return;
        }
        if (code == SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS) {
            voiceState = "denied";
        } else if ((code == SpeechRecognizer.ERROR_NO_MATCH || code == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
                || code == SpeechRecognizer.ERROR_RECOGNIZER_BUSY) && retries < 6) {
            retries++;
            runOnUiThread(() -> {
                try {
                    if (recognizer != null) {
                        recognizer.cancel();
                    }
                } catch (Throwable ignored) {
                }
                startRecognizer();
            });
        } else if (code == SpeechRecognizer.ERROR_NO_MATCH || code == SpeechRecognizer.ERROR_SPEECH_TIMEOUT) {
            voiceError = "I didn't hear anything. Tap Try again when you're ready.";
            voiceState = "error";
        } else if (code == SpeechRecognizer.ERROR_NETWORK || code == SpeechRecognizer.ERROR_NETWORK_TIMEOUT) {
            voiceError = "Speech recognition needs an internet connection.";
            voiceState = "error";
        } else {
            voiceError = "I couldn't hear you (error " + code + "). Try again.";
            voiceState = "error";
        }
    }

    public void voiceSpeak(String text) {
        voiceState = "speaking";
        stopRecognizer();
        final List<String> chunks = new ArrayList<>();
        String rest = text == null ? "" : text;
        while (rest.length() > 3500) {
            int cut = rest.lastIndexOf(". ", 3500);
            if (cut < 1000) cut = 3500;
            chunks.add(rest.substring(0, cut + 1));
            rest = rest.substring(cut + 1);
        }
        if (!rest.trim().isEmpty()) {
            chunks.add(rest);
        }
        speakChunksLeft = chunks.size();
        if (chunks.isEmpty()) {
            voiceState = "idle";
            return;
        }
        runOnUiThread(() -> {
            if (tts == null) {
                tts = new TextToSpeech(this, status -> {
                    ttsReady = status == TextToSpeech.SUCCESS;
                    if (ttsReady) {
                        tts.setLanguage(Locale.getDefault());
                        tts.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                            public void onStart(String id) {}
                            public void onDone(String id) { chunkFinished(); }
                            public void onError(String id) { chunkFinished(); }
                        });
                        speakChunks(chunks);
                    } else {
                        voiceState = "idle";
                    }
                });
            } else if (ttsReady) {
                speakChunks(chunks);
            } else {
                voiceState = "idle";
            }
        });
    }

    private void speakChunks(List<String> chunks) {
        int k = 0;
        for (String c : chunks) {
            Bundle b = new Bundle();
            tts.speak(c, k == 0 ? TextToSpeech.QUEUE_FLUSH : TextToSpeech.QUEUE_ADD, b, "mysion_" + (k++));
        }
    }

    private void chunkFinished() {
        speakChunksLeft--;
        if (speakChunksLeft <= 0 && "speaking".equals(voiceState)) {
            voiceState = "idle";
        }
    }

    public void voiceStopSpeaking() {
        speakChunksLeft = 0;
        voiceState = "idle";
        runOnUiThread(() -> {
            try {
                if (tts != null) tts.stop();
            } catch (Throwable ignored) {
            }
        });
    }

    private void stopRecognizer() {
        runOnUiThread(() -> {
            try {
                if (recognizer != null) {
                    recognizer.cancel();
                    recognizer.destroy();
                    recognizer = null;
                }
            } catch (Throwable ignored) {
            }
        });
    }

    public void voiceStop() {
        voiceState = "idle";
        voicePartial = "";
        voiceFinal = "";
        speakChunksLeft = 0;
        stopRecognizer();
        runOnUiThread(() -> {
            try {
                if (tts != null) tts.stop();
            } catch (Throwable ignored) {
            }
        });
    }

    public String getVoiceState() { return voiceState; }
    public String getVoicePartial() { return voicePartial; }
    public String getVoiceError() { return voiceError; }
    public float getVoiceLevel() { return voiceRms; }

    public String takeVoiceFinal() {
        String t = voiceFinal;
        voiceFinal = "";
        return t;
    }

    @Override
    protected void onDestroy() {
        try {
            if (recognizer != null) recognizer.destroy();
            if (tts != null) {
                tts.stop();
                tts.shutdown();
            }
        } catch (Throwable ignored) {
        }
        super.onDestroy();
    }

    // ------------------------------------------------------------------------------------------
    // Attachments
    // ------------------------------------------------------------------------------------------

    public void pickFiles() {
        runOnUiThread(() -> picker.launch(new String[]{"*/*"}));
    }

    private void onPicked(List<Uri> uris) {
        if (uris == null || uris.isEmpty()) {
            return;
        }
        io.execute(() -> {
            for (Uri uri : uris) {
                try {
                    importOne(uri);
                } catch (Throwable t) {
                    // skip files that can't be read
                }
            }
        });
    }

    private File mediaDir() {
        File d = new File(getFilesDir(), "media");
        d.mkdirs();
        return d;
    }

    private static void writeAtomic(File f, String text) throws Exception {
        File tmp = new File(f.getParentFile(), f.getName() + ".tmp");
        try (OutputStream o = new FileOutputStream(tmp)) {
            o.write(text.getBytes("UTF-8"));
        }
        if (!tmp.renameTo(f)) {
            throw new Exception("rename failed");
        }
    }

    private void importOne(Uri uri) throws Exception {
        ContentResolver cr = getContentResolver();
        String name = "file";
        try (Cursor c = cr.query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int i = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (i >= 0 && c.getString(i) != null) {
                    name = c.getString(i);
                }
            }
        }
        String mime = cr.getType(uri);
        if (mime == null) {
            mime = "application/octet-stream";
        }
        String stamp = String.valueOf(System.currentTimeMillis()) + "_" + (int) (Math.random() * 1000);
        String kind;
        File out;
        String thumb = "";
        if (mime.startsWith("image/")) {
            kind = "image";
            out = new File(mediaDir(), "att_" + stamp + ".jpg");
            importImage(uri, out);
            name = baseName(name) + ".jpg";
            mime = "image/jpeg";
        } else if (mime.startsWith("video/")) {
            kind = "video";
            String ext = name.contains(".") ? name.substring(name.lastIndexOf('.')) : ".mp4";
            out = new File(mediaDir(), "att_" + stamp + ext);
            copy(uri, out);
            File sheet = new File(mediaDir(), "att_" + stamp + "_sheet.jpg");
            if (makeThumb(out, sheet, 4)) {
                thumb = sheet.getAbsolutePath();
            }
        } else {
            kind = "doc";
            String ext = name.contains(".") ? name.substring(name.lastIndexOf('.')) : "";
            out = new File(mediaDir(), "att_" + stamp + ext);
            copy(uri, out);
        }
        JSONObject j = new JSONObject();
        j.put("kind", kind);
        j.put("path", out.getAbsolutePath());
        j.put("name", name);
        j.put("mime", mime);
        j.put("thumb", thumb);
        File inbox = new File(getFilesDir(), "inbox");
        inbox.mkdirs();
        File meta = new File(inbox, stamp + ".json");
        File tmp = new File(inbox, stamp + ".tmp");
        try (OutputStream o = new FileOutputStream(tmp)) {
            o.write(j.toString().getBytes("UTF-8"));
        }
        tmp.renameTo(meta);
    }

    private static String baseName(String n) {
        int i = n.lastIndexOf('.');
        return i > 0 ? n.substring(0, i) : n;
    }

    private void copy(Uri uri, File out) throws Exception {
        try (InputStream in = getContentResolver().openInputStream(uri); OutputStream o = new FileOutputStream(out)) {
            byte[] buf = new byte[64 * 1024];
            int n;
            while ((n = in.read(buf)) > 0) {
                o.write(buf, 0, n);
            }
        }
    }

    /** Decode, shrink to at most 2048 px, apply EXIF rotation, save as JPEG. */
    private void importImage(Uri uri, File out) throws Exception {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            BitmapFactory.decodeStream(in, null, bounds);
        }
        int sample = 1;
        while (Math.max(bounds.outWidth, bounds.outHeight) / sample > 4096) {
            sample *= 2;
        }
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inSampleSize = sample;
        Bitmap bmp;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            bmp = BitmapFactory.decodeStream(in, null, o);
        }
        if (bmp == null) {
            throw new Exception("not an image");
        }
        int rotation = 0;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            int ori = new ExifInterface(in).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
            if (ori == ExifInterface.ORIENTATION_ROTATE_90) rotation = 90;
            else if (ori == ExifInterface.ORIENTATION_ROTATE_180) rotation = 180;
            else if (ori == ExifInterface.ORIENTATION_ROTATE_270) rotation = 270;
        } catch (Throwable ignored) {
        }
        float scale = Math.min(1f, 2048f / Math.max(bmp.getWidth(), bmp.getHeight()));
        Matrix m = new Matrix();
        m.postScale(scale, scale);
        if (rotation != 0) {
            m.postRotate(rotation);
        }
        Bitmap fin = Bitmap.createBitmap(bmp, 0, 0, bmp.getWidth(), bmp.getHeight(), m, true);
        try (OutputStream os = new FileOutputStream(out)) {
            fin.compress(Bitmap.CompressFormat.JPEG, 88, os);
        }
    }

    /** Save `frames` evenly spaced frames of a video as one picture (1 = a single frame, 4 = 2x2 sheet). */
    private boolean makeThumb(File video, File out, int frames) {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try {
            r.setDataSource(video.getAbsolutePath());
            String d = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
            long durUs = (d == null ? 0 : Long.parseLong(d)) * 1000L;
            int cols = frames == 1 ? 1 : 2;
            int tile = frames == 1 ? 640 : 512;
            Bitmap sheet = null;
            Canvas canvas = null;
            int tileH = 0;
            for (int i = 0; i < frames; i++) {
                long t = frames == 1 ? durUs / 2 : (long) (durUs * (i + 0.5) / frames);
                Bitmap f = r.getFrameAtTime(t, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
                if (f == null) {
                    continue;
                }
                if (sheet == null) {
                    tileH = Math.max(1, f.getHeight() * tile / f.getWidth());
                    int rows = (frames + cols - 1) / cols;
                    sheet = Bitmap.createBitmap(tile * cols, tileH * rows, Bitmap.Config.ARGB_8888);
                    canvas = new Canvas(sheet);
                    canvas.drawColor(0xFF000000);
                }
                Bitmap s = Bitmap.createScaledBitmap(f, tile, tileH, true);
                canvas.drawBitmap(s, (i % cols) * tile, (i / cols) * tileH, null);
            }
            if (sheet == null) {
                return false;
            }
            try (OutputStream os = new FileOutputStream(out)) {
                sheet.compress(Bitmap.CompressFormat.JPEG, 82, os);
            }
            return true;
        } catch (Throwable t) {
            return false;
        } finally {
            try {
                r.release();
            } catch (Throwable ignored) {
            }
        }
    }

    /** Preview picture for a generated video; returns its path or "". */
    public String videoThumb(String path) {
        File out = new File(path + ".jpg");
        return makeThumb(new File(path), out, 1) ? out.getAbsolutePath() : "";
    }

    // ------------------------------------------------------------------------------------------
    // Viewing and saving media
    // ------------------------------------------------------------------------------------------

    public void openMedia(String path, String mime) {
        runOnUiThread(() -> {
            try {
                Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", new File(path));
                Intent i = new Intent(Intent.ACTION_VIEW);
                i.setDataAndType(uri, mime == null || mime.isEmpty() ? "*/*" : mime);
                i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(i);
            } catch (Exception ignored) {
            }
        });
    }

    /** Copy a picture or video into the gallery (Android 10+). */
    public boolean saveToGallery(String path, String mime) {
        if (Build.VERSION.SDK_INT < 29) {
            return false;
        }
        try {
            boolean video = mime != null && mime.startsWith("video/");
            ContentValues v = new ContentValues();
            File src = new File(path);
            v.put(MediaStore.MediaColumns.DISPLAY_NAME, "Mysion_" + System.currentTimeMillis() + "_" + src.getName());
            v.put(MediaStore.MediaColumns.MIME_TYPE, mime);
            v.put(MediaStore.MediaColumns.RELATIVE_PATH, (video ? "Movies" : "Pictures") + "/Mysion");
            Uri dest = getContentResolver().insert(
                    video ? MediaStore.Video.Media.EXTERNAL_CONTENT_URI : MediaStore.Images.Media.EXTERNAL_CONTENT_URI, v);
            if (dest == null) {
                return false;
            }
            try (InputStream in = new java.io.FileInputStream(src); OutputStream o = getContentResolver().openOutputStream(dest)) {
                byte[] buf = new byte[64 * 1024];
                int n;
                while ((n = in.read(buf)) > 0) {
                    o.write(buf, 0, n);
                }
            }
            return true;
        } catch (Exception e) {
            return false;
        }
    }
}
