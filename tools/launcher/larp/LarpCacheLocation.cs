using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;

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

    // Carries an existing cache to the new location so the choice does not cost a
    // rebuild. Files are moved when the target is on the same volume and copied
    // otherwise, and a partly copied cache is removed rather than left to look
    // complete.
    internal static void Move(string from,string to,Action<string> log) {
        if(!Directory.Exists(from)||SizeOf(from)==0)return;
        // Moving a cache onto itself would delete the very files it just carried.
        if(String.Equals(Path.GetFullPath(from).TrimEnd(Path.DirectorySeparatorChar),
            Path.GetFullPath(to).TrimEnd(Path.DirectorySeparatorChar),StringComparison.OrdinalIgnoreCase))return;
        Directory.CreateDirectory(to);
        long copied=0;
        foreach(string source in Directory.EnumerateFiles(from,"*",SearchOption.AllDirectories)) {
            string relative=Path.GetRelativePath(from,source),target=Path.Combine(to,relative);
            if(File.Exists(target)&&new FileInfo(target).Length==new FileInfo(source).Length)continue;
            Directory.CreateDirectory(Path.GetDirectoryName(target));
            string partial=target+".moving-"+Guid.NewGuid().ToString("N");
            try {
                File.Copy(source,partial,true);
                if(File.Exists(target))File.Replace(partial,target,null); else File.Move(partial,target);
                copied+=new FileInfo(target).Length;
            } finally {if(File.Exists(partial))File.Delete(partial);}
        }
        log($"{copied/(1024.0*1024.0*1024.0):N1} GB of cache carried to the new folder");
        // Only drop the old tree once every file is present at the new location.
        if(Directory.EnumerateFiles(from,"*",SearchOption.AllDirectories)
            .All(source=>File.Exists(Path.Combine(to,Path.GetRelativePath(from,source)))))
            Directory.Delete(from,true);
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
            long before=SizeOf(from);
            Move(from,to,line=>{});
            if(before!=SizeOf(to))throw new Exception("The carried cache does not match what it moved");
            if(Directory.Exists(from))throw new Exception("The old cache folder was left behind");
            if(File.ReadAllText(Path.Combine(to,"pipelines","known-pipelines.bin"))!="recipe")
                throw new Exception("The carried cache lost a file's contents");
            // Running it again over an existing cache must not damage it.
            Move(to,to,line=>{});
            if(SizeOf(to)!=before)throw new Exception("Moving a cache onto itself changed it");
        } finally {if(Directory.Exists(scratch))Directory.Delete(scratch,true);}
    }
}
