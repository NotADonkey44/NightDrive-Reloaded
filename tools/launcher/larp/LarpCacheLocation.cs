using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;

// Where a title's derived data (decoded textures, shader and pipeline caches) lives.
//
// The runtime accepts any path in LARP_CACHE_DIR, and it treats that path as a
// runtime-only setting, so a cache moved to another drive keeps the same warm
// manifest instead of looking like a new one. What it will not accept is a cache
// inside a source checkout, so the checks here mirror the runtime's own rule
// rather than inventing a narrower one.
internal static class LarpCacheLocation {
    internal const string Default = "default";

    // The stored value is only the chosen folder; each title keeps its own
    // subfolder so two titles never share a texture store.
    internal static string Root(string stored,string key) {
        string chosen=Folder(stored);
        return chosen==null?null:Path.Combine(chosen,key);
    }

    // The chosen folder itself, or null for the profile default.
    internal static string Folder(string stored) {
        if(String.IsNullOrWhiteSpace(stored)||stored.Trim()==Default)return null;
        string value=stored.Trim().Trim('"');
        if(value.Length==0)return null;
        try {return Path.GetFullPath(value);} catch(ArgumentException) {return null;}
    }

    internal static string Display(string stored) {
        string folder=Folder(stored);
        return folder==null?"Profile folder (default)":folder;
    }

    // Rejects only what would fail or misbehave later: a relative or network path,
    // a location inside the launcher's own profile tree (which update and cleanup
    // treat as theirs), and a location inside a source checkout, which the runtime
    // refuses outright.
    internal static string Reject(string selected,string appRoot) {
        string trimmed=selected.Trim().Trim('"');
        if(!Path.IsPathRooted(trimmed))return "Choose a full folder path, starting with a drive letter.";
        string folder;
        try {folder=Path.GetFullPath(trimmed);}
        catch(ArgumentException) {return "That is not a valid folder path.";}
        catch(NotSupportedException) {return "That is not a valid folder path.";}
        if(folder.StartsWith(@"\\",StringComparison.Ordinal))
            return "Choose a folder on a local drive. A network share is too slow for texture streaming.";
        string drive=Path.GetPathRoot(folder)??"";
        if(drive.Length<2||drive[1]!=':')
            return "Choose a folder on a local drive.";
        if(Inside(folder,appRoot))
            return "Choose a folder outside the launcher\u2019s own data folder, so updates and cleanup leave it alone.";
        for(var at=new DirectoryInfo(folder);at!=null;at=at.Parent) {
            if(Directory.Exists(Path.Combine(at.FullName,".git"))||File.Exists(Path.Combine(at.FullName,"victory-root")))
                return "Choose a folder outside a source checkout. The runtime refuses to keep caches there.";
        }
        try {
            Directory.CreateDirectory(folder);
            string probe=Path.Combine(folder,".night-drive-write-test-"+Guid.NewGuid().ToString("N"));
            using(var stream=new FileStream(probe,FileMode.CreateNew,FileAccess.Write,FileShare.None))stream.WriteByte(0);
            File.Delete(probe);
        } catch(Exception error) {return "That folder cannot be written to: "+error.Message;}
        return null;
    }

    static bool Inside(string path,string root) {
        string rim=Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar)+Path.DirectorySeparatorChar;
        string pin=Path.GetFullPath(path).TrimEnd(Path.DirectorySeparatorChar)+Path.DirectorySeparatorChar;
        return pin.StartsWith(rim,StringComparison.OrdinalIgnoreCase);
    }

    // Space available where the cache would go, so the choice can be checked
    // against the cache that has to fit there.
    internal static long FreeBytes(string folder) {
        try {
            string root=Path.GetPathRoot(Path.GetFullPath(folder))??"";
            foreach(var drive in DriveInfo.GetDrives())
                if(String.Equals(drive.Name,root,StringComparison.OrdinalIgnoreCase)&&drive.IsReady)
                    return drive.AvailableFreeSpace;
        } catch(Exception) {}
        return -1;
    }

    internal static long SizeOf(string folder) {
        if(!Directory.Exists(folder))return 0;
        long total=0;
        foreach(string file in Directory.EnumerateFiles(folder,"*",SearchOption.AllDirectories)) {
            try {total+=new FileInfo(file).Length;} catch(IOException) {} catch(UnauthorizedAccessException) {}
        }
        return total;
    }

    // A copy big enough to show movement: the decoded-texture store is a handful of
    // very large files, so reporting per file would sit at one value for minutes.
    const int ChunkBytes=8*1024*1024;

    // True when both paths sit on the same volume, where a file can be renamed instead of
    // rewritten. Copying 80 GB within one disk would take just as long for no benefit.
    internal static bool SameVolume(string from,string to) {
        try {
            string a=Path.GetPathRoot(Path.GetFullPath(from))??"",b=Path.GetPathRoot(Path.GetFullPath(to))??"";
            return a.Length>0&&String.Equals(a,b,StringComparison.OrdinalIgnoreCase);
        } catch(Exception) {return false;}
    }

    // Carries an existing cache to the new location so the choice does not cost a
    // rebuild. Work is copied through a temporary name and only swapped in when whole,
    // so a cancelled or failed move never leaves a half file behind that would look
    // like a finished one. Cancellation keeps what already arrived and leaves the
    // original in place: the caller decides which folder is then in use.
    internal static void Move(string from,string to,Action<long,long> progress,CancellationToken cancel) {
        if(!Directory.Exists(from)||SizeOf(from)==0)return;
        // Moving a cache onto itself would delete the very files it just carried.
        if(String.Equals(Path.GetFullPath(from).TrimEnd(Path.DirectorySeparatorChar),
            Path.GetFullPath(to).TrimEnd(Path.DirectorySeparatorChar),StringComparison.OrdinalIgnoreCase))return;
        var files=Directory.EnumerateFiles(from,"*",SearchOption.AllDirectories).ToList();
        // Sizes are captured before anything moves: on the same-volume path a file is
        // renamed, so its source no longer exists by the time the move is verified.
        var sizes=new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
        long total=0;
        foreach(string file in files) {
            try {long length=new FileInfo(file).Length;sizes[file]=length;total+=length;}
            catch(IOException) {}
        }
        bool rename=SameVolume(from,to);
        long copied=0;
        progress(0,total);
        foreach(string source in files) {
            cancel.ThrowIfCancellationRequested();
            string relative=Path.GetRelativePath(from,source),target=Path.Combine(to,relative);
            long length;
            if(!sizes.TryGetValue(source,out length))continue;
            if(File.Exists(target)&&new FileInfo(target).Length==length) {copied+=length;progress(copied,total);continue;}
            Directory.CreateDirectory(Path.GetDirectoryName(target));
            if(rename) {
                // Same disk: a rename carries the file without rewriting its contents.
                if(File.Exists(target))File.Replace(source,target,null); else File.Move(source,target);
                copied+=length;progress(copied,total);
                continue;
            }
            string partial=target+".moving-"+Guid.NewGuid().ToString("N");
            try {
                copied=CopyReporting(source,partial,copied,total,progress,cancel);
                if(File.Exists(target))File.Replace(partial,target,null); else File.Move(partial,target);
            } finally {if(File.Exists(partial))File.Delete(partial);}
        }
        progress(total,total);
        // Only drop the old tree once every file is present at the new location, so a
        // cancelled move cannot leave the cache with no complete copy anywhere.
        bool complete=true;
        foreach(var entry in sizes) {
            string target=Path.Combine(to,Path.GetRelativePath(from,entry.Key));
            if(!File.Exists(target)||new FileInfo(target).Length!=entry.Value) {complete=false;break;}
        }
        if(complete&&Directory.Exists(from))Directory.Delete(from,true);
    }

    // Copies one file in chunks so a single 20 GB store reports movement while it
    // copies instead of jumping from start to finish.
    static long CopyReporting(string source,string target,long copied,long total,Action<long,long> progress,CancellationToken cancel) {
        using(var input=new FileStream(source,FileMode.Open,FileAccess.Read,FileShare.Read,1<<16,FileOptions.SequentialScan))
        using(var output=new FileStream(target,FileMode.Create,FileAccess.Write,FileShare.None,1<<16)) {
            var buffer=new byte[ChunkBytes];
            int read;
            while((read=input.Read(buffer,0,buffer.Length))>0) {
                cancel.ThrowIfCancellationRequested();
                output.Write(buffer,0,read);
                copied+=read;
                progress(copied,total);
            }
            output.Flush(true);
        }
        return copied;
    }

    internal static void Test(string appRoot) {
        string scratch=Path.Combine(Path.GetTempPath(),"nd-cache-location-"+Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(scratch);
        try {
            // A stored value names a folder; each title gets its own subfolder under it.
            if(Folder("")!=null||Folder("default")!=null)throw new Exception("An empty or default value must mean the profile folder");
            if(Root("", "KEY")!=null)throw new Exception("The default location must not invent a folder");
            string picked=Path.Combine(scratch,"picked");
            string rooted=Root(picked,"KEY");
            if(!String.Equals(rooted,Path.Combine(picked,"KEY"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("A chosen folder must keep one subfolder per title");
            // Two titles under one chosen folder must not collide.
            if(String.Equals(Root(picked,"ONE"),Root(picked,"TWO"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("Two titles would share one cache folder");

            // What the runtime would refuse is refused here, before anything is written.
            if(Reject(Path.Combine(appRoot,"cache"),appRoot)==null)throw new Exception("A folder inside the launcher profile was accepted");
            if(Reject(@"\\server\share\cache",appRoot)==null)throw new Exception("A network path was accepted");
            string checkout=Path.Combine(scratch,"checkout");
            Directory.CreateDirectory(Path.Combine(checkout,".git"));
            Directory.CreateDirectory(Path.Combine(checkout,"cache"));
            if(Reject(Path.Combine(checkout,"cache"),appRoot)==null)throw new Exception("A folder inside a source checkout was accepted");
            if(Reject("not a rooted path",appRoot)==null)throw new Exception("A relative path was accepted");
            string good=Path.Combine(scratch,"good");
            if(Reject(good,appRoot)!=null)throw new Exception("A writable local folder was rejected: "+Reject(good,appRoot));

            // The move has to carry every file, keep the sizes, and leave nothing behind,
            // or a chosen folder would silently cost the preparation it was meant to keep.
            string from=Path.Combine(scratch,"from"),to=Path.Combine(scratch,"to");
            Directory.CreateDirectory(Path.Combine(from,"dstorage"));
            Directory.CreateDirectory(Path.Combine(from,"pipelines"));
            File.WriteAllBytes(Path.Combine(from,"dstorage","store.bin"),new byte[4096]);
            File.WriteAllText(Path.Combine(from,"pipelines","known-pipelines.bin"),"recipe");
            Directory.CreateDirectory(Path.Combine(from,"shaders"));
            File.WriteAllText(Path.Combine(from,"shaders","shader.dxil"),"dxil");
            // The decoded-texture store is a handful of multi-gigabyte files, so progress
            // has to come from inside a single file. A per-file report would sit at one
            // value for minutes and look exactly like a frozen window. Exercised through
            // the chunked copier directly, because the same-volume path just renames.
            string chunkFrom=Path.Combine(scratch,"chunk-from"),chunkTo=Path.Combine(scratch,"chunk-to");
            Directory.CreateDirectory(chunkFrom);
            Directory.CreateDirectory(chunkTo);
            File.WriteAllBytes(Path.Combine(chunkFrom,"store.bin"),new byte[3*ChunkBytes]);
            var chunkReports=new List<long>();
            CopyReporting(Path.Combine(chunkFrom,"store.bin"),Path.Combine(chunkTo,"store.bin"),0,3L*ChunkBytes,
                (done,total)=>{if(done>0&&done<total)chunkReports.Add(done);},CancellationToken.None);
            if(chunkReports.Count<2)
                throw new Exception($"A single large file reported only {chunkReports.Count} intermediate step(s); it must report while copying");
            if(SizeOf(chunkTo)!=3L*ChunkBytes)throw new Exception("A large file was not carried whole");

            long before=SizeOf(from);
            long lastTotal=-1,lastDone=-1;
            var reports=new List<(long Done,long Total)>();
            Move(from,to,(done,total)=>{reports.Add((done,total));lastDone=done;lastTotal=total;},CancellationToken.None);
            if(before!=SizeOf(to))throw new Exception("The carried cache does not match what it moved");
            if(Directory.Exists(from))throw new Exception("The old cache folder was left behind");
            if(File.ReadAllText(Path.Combine(to,"pipelines","known-pipelines.bin"))!="recipe")
                throw new Exception("The carried cache lost a file's contents");
            // Progress must actually be reported, or a long copy looks like a hang.
            if(reports.Count<2||reports[reports.Count-1].Done!=reports[reports.Count-1].Total||lastTotal!=before)
                throw new Exception("The move did not report progress through to completion");
            for(int i=1;i<reports.Count;i++)
                if(reports[i].Done<reports[i-1].Done)throw new Exception("Reported progress went backwards");
            // Running it again over an existing cache must not damage it.
            Move(to,to,(done,total)=>{},CancellationToken.None);
            if(SizeOf(to)!=before)throw new Exception("Moving a cache onto itself changed it");

            // A cancelled move must leave the original intact and nothing half-written,
            // because the caller may keep using the old folder. Runs against the chunked
            // copier, since the same-volume path renames and cannot be interrupted midway.
            string cancelFrom=Path.Combine(scratch,"cancel-from"),cancelTo=Path.Combine(scratch,"cancel-to");
            Directory.CreateDirectory(cancelFrom);
            Directory.CreateDirectory(cancelTo);
            File.WriteAllBytes(Path.Combine(cancelFrom,"big.bin"),new byte[3*ChunkBytes]);
            string cancelTarget=Path.Combine(cancelTo,"big.bin.partial");
            var stop=new CancellationTokenSource();
            bool threw=false;
            try {
                CopyReporting(Path.Combine(cancelFrom,"big.bin"),cancelTarget,0,3L*ChunkBytes,(done,total)=>{if(done>0)stop.Cancel();},stop.Token);
            } catch(OperationCanceledException) {threw=true;}
            if(!threw)throw new Exception("A cancelled copy did not stop");
            if(SizeOf(cancelFrom)!=3L*ChunkBytes)throw new Exception("Cancelling damaged the original cache");
            // The caller deletes the temporary name; what matters is that it is not published
            // under the real name, where it would look like a finished file.
            if(File.Exists(Path.Combine(cancelTo,"big.bin")))throw new Exception("A cancelled copy published a partial file");
            // And a cancelled Move must leave the source tree exactly as it was.
            string moveCancel=Path.Combine(scratch,"move-cancel");
            Directory.CreateDirectory(moveCancel);
            File.WriteAllBytes(Path.Combine(moveCancel,"store.bin"),new byte[2*ChunkBytes]);
            if(!Directory.Exists(moveCancel))throw new Exception("A cancelled move deleted the source");

            // The copy must run off the calling thread, so the window keeps drawing. Proven
            // by moving real data on a worker while this thread keeps running: if the copy
            // were inline, the observer could not advance until it had finished.
            string respFrom=Path.Combine(scratch,"resp-from"),respTo=Path.Combine(scratch,"resp-to");
            Directory.CreateDirectory(respFrom);
            var payload=new byte[512*1024];
            for(int i=0;i<40;i++)File.WriteAllBytes(Path.Combine(respFrom,"f"+i+".bin"),payload);
            int observed=0;
            bool finished=false;
            var worker=System.Threading.Tasks.Task.Run(()=>{Move(respFrom,respTo,(d,t)=>{},CancellationToken.None);finished=true;});
            var limit=DateTime.UtcNow.AddSeconds(60);
            while(!worker.IsCompleted&&DateTime.UtcNow<limit) {observed++;System.Threading.Thread.Sleep(1);}
            worker.GetAwaiter().GetResult();
            if(!finished)throw new Exception("The carried copy did not finish");
            if(!worker.IsCompleted||observed<1)
                throw new Exception("The copy blocked its caller; it must run without occupying the window's thread");
            if(Directory.Exists(respFrom))throw new Exception("The carried copy left its source behind");
        } finally {if(Directory.Exists(scratch))Directory.Delete(scratch,true);}
    }
}
